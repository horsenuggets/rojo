use std::{
    collections::HashSet,
    io,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};

use crossbeam_channel::Sender;
use memofs::{IoResultExt, Vfs};
use thiserror::Error;

use crate::{
    change_processor::{ChangeProcessor, TreeMutation},
    message_queue::MessageQueue,
    project::{Project, ProjectError},
    session_id::SessionId,
    snapshot::{
        apply_patch_set, compute_patch_set, InstanceContext, InstanceSnapshot, RequireContext,
        RojoTree,
    },
    snapshot_middleware::snapshot_from_vfs,
    syncback::from_studio::ExcludedStudioChild,
};

/// Immutable live-sync policy, separate from per-write conflict authority.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize, clap::ValueEnum,
)]
#[serde(rename_all = "kebab-case")]
#[clap(rename_all = "kebab-case")]
pub enum SyncDirection {
    FsToStudio,
    StudioToFs,
    Bidirectional,
}

impl SyncDirection {
    pub const ALL: [Self; 3] = [Self::FsToStudio, Self::StudioToFs, Self::Bidirectional];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::FsToStudio => "fs-to-studio",
            Self::StudioToFs => "studio-to-fs",
            Self::Bidirectional => "bidirectional",
        }
    }
}

/// Forward-only boundaries must be negotiated, never inferred from capture rules.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ForwardSyncPolicy {
    pub excluded_children: Vec<ExcludedStudioChild>,
    pub require_initial_confirmation: bool,
}

impl ForwardSyncPolicy {
    /// Check only public virtual structure. Protected Studio children are never read.
    pub(crate) fn validate_tree(&self, tree: &RojoTree) -> anyhow::Result<()> {
        if self.excluded_children.is_empty() {
            return Ok(());
        }
        let root = tree.get_instance(tree.get_root_id()).unwrap();
        anyhow::ensure!(
            root.class_name() == "DataModel",
            "Protected forward sync requires a DataModel project root"
        );
        for exclusion in &self.excluded_children {
            let parsed: ExcludedStudioChild =
                format!("{}/{}", exclusion.service(), exclusion.child()).parse()?;
            anyhow::ensure!(parsed == *exclusion, "Malformed forward child exclusion");
            let database = rbx_reflection_database::get()?;
            anyhow::ensure!(
                database
                    .classes
                    .get(exclusion.service())
                    .is_some_and(|class| {
                        class.tags.contains(&rbx_reflection::ClassTag::Service)
                    }),
                "A forward child exclusion must name a reflected Roblox service"
            );
            let mut matches = root.children().iter().filter_map(|id| {
                let child = tree.get_instance(*id).unwrap();
                (child.name() == exclusion.service()).then_some(child)
            });
            let service = matches.next().ok_or_else(|| {
                anyhow::anyhow!("A protected child service has no project mapping")
            })?;
            anyhow::ensure!(
                matches.next().is_none(),
                "A protected child service has ambiguous project mappings"
            );
            anyhow::ensure!(
                service.class_name() == exclusion.service(),
                "A protected child service must use its exact service class and name"
            );
            anyhow::ensure!(
                !service.children().iter().any(|id| {
                    tree.get_instance(*id).unwrap().name() == exclusion.child()
                }),
                "Filesystem content overlaps a protected Studio child. Stop and resolve the project mapping before reconnecting"
            );
        }
        Ok(())
    }
}

/// Contains all of the state for a Rojo serve session. A serve session is used
/// when we need to build a Rojo tree and possibly rebuild it when input files
/// change.
///
/// Nothing here is specific to any Rojo interface. Though the primary way to
/// interact with a serve session is Rojo's HTTP right now, there's no reason
/// why Rojo couldn't expose an IPC or channels-based API for embedding in the
/// future. `ServeSession` would be roughly the right interface to expose for
/// those cases.
pub struct ServeSession {
    /// The object responsible for listening to changes from the in-memory
    /// filesystem, applying them, updating the Roblox instance tree, and
    /// routing messages through the session's message queue to any connected
    /// clients.
    ///
    /// SHOULD BE DROPPED FIRST! ServeSession and ChangeProcessor communicate
    /// with eachother via channels. If ServeSession hangs up those channels
    /// before dropping the ChangeProcessor, its thread will panic with a
    /// RecvError, causing the main thread to panic on drop.
    ///
    /// Allowed to be unused because it has side effects when dropped.
    #[allow(unused)]
    change_processor: ChangeProcessor,

    /// When the serve session was started. Used only for user-facing
    /// diagnostics.
    start_time: Instant,

    /// The root project for the serve session.
    ///
    /// This will be defined if a folder with a `default.project.json` file was
    /// used for starting the serve session, or if the user specified a full
    /// path to a `.project.json` file.
    root_project: Arc<Project>,

    document_baseline: Option<memofs::VfsObservation>,

    // Retain identity while the project exists. Recovery must survive its deletion or rename.
    checkpoint_identity: PathBuf,

    // Serialize request-local Stores without weakening the independent-process OS lock.
    checkpoint_gate: Mutex<()>,

    /// A randomly generated ID for this serve session. It's used to ensure that
    /// a client doesn't begin connecting to a different server part way through
    /// an operation that needs to be atomic.
    session_id: SessionId,

    /// Fixed at construction. Filesystem reconciliation still runs in every mode
    /// to retain current ownership and conflict baselines.
    sync_direction: Option<SyncDirection>,

    /// The tree of Roblox instances associated with this session that will be
    /// updated in real-time. This is derived from the session's VFS and will
    /// eventually be mutable to connected clients.
    tree: Arc<Mutex<RojoTree>>,

    /// An in-memory filesystem containing all of the files relevant for this
    /// live session.
    ///
    /// The main use for accessing it from the session is for debugging issues
    /// with Rojo's live-sync protocol.
    vfs: Arc<Vfs>,

    /// A queue of changes that have been applied to `tree` that affect clients.
    ///
    /// Clients to the serve session will subscribe to this queue either
    /// directly or through the HTTP API to be notified of mutations that need
    /// to be applied.
    message_queue: Arc<MessageQueue>,

    /// A channel to send mutation requests on. These will be handled by the
    /// ChangeProcessor and trigger changes in the tree.
    tree_mutation_sender: Sender<TreeMutation>,

    export_jobs: Arc<crate::web::export::ExportJobs>,
}

/// What a session does with state an interrupted transaction left in `.rojo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartupRecovery {
    /// Recover before reading the project, which can write to it.
    Recover,
    /// Refuse to start while anything is pending, so starting never writes.
    RefusePending,
}

fn refuse_pending_recovery(vfs: &Vfs, project: &Project) -> io::Result<()> {
    let pending = crate::syncback::relocation::pending_recovery(vfs, project)?;
    if pending.is_empty() {
        return Ok(());
    }
    let root = project.folder_location();
    let directories: Vec<_> = pending
        .iter()
        .map(|path| {
            format!(
                "\"{}\"",
                crate::path_serializer::display_absolute(path.strip_prefix(root).unwrap_or(path))
            )
        })
        .collect();
    Err(io::Error::other(format!(
        "Refused to plan because an interrupted syncback left recovery state in {}. Planning never recovers, since recovery writes to the project. Run Rojo+ once without \"--plan\" to recover, then plan again",
        directories.join(", ")
    )))
}

// Validate relayout witnesses before either recovery pass mutates sources. Legacy
// records remain conservative; paths alone cannot prove historical package ownership.
fn preflight_startup_recovery(
    vfs: &Vfs,
    project: &Project,
    packages: Option<&crate::package_sources::PackageSources>,
) -> io::Result<()> {
    use memofs::IoResultExt;
    use std::path::Component;

    let root = project.folder_location();
    let failure = |path: &Path, reason: &str| {
        io::Error::other(format!(
            "Startup recovery refused for {} ({reason}). Journal and backups retained. Restore the original canonical directories and Wally ownership, or copy backups to a safe location and reconcile manually before retrying",
            path.display()
        ))
    };
    for cache in [
        crate::syncback::relocation::cache_directory(project),
        crate::syncback::relocation::relayout_directory(project),
    ] {
        for ancestor in cache.ancestors() {
            if let Some(canonical) = vfs.canonicalize(ancestor).with_not_found()? {
                if canonical != ancestor {
                    return Err(failure(
                        &cache,
                        "Recovery cache traverses a noncanonical ancestor",
                    ));
                }
                break;
            }
        }
    }
    let relayouts = crate::syncback::relocation::relayout_directory(project);
    let Some(folders) = vfs.read_dir(&relayouts).with_not_found()? else {
        return Ok(());
    };
    for folder in folders {
        let folder = folder?.path().to_path_buf();
        if vfs.canonicalize(&folder)? != folder {
            return Err(failure(
                &folder,
                "Relayout backup directory is not canonical",
            ));
        }
        let Some(bytes) = vfs
            .read(folder.join(crate::syncback::relocation::RELAYOUT_MANIFEST_NAME))
            .with_not_found()?
        else {
            continue;
        };
        let Ok(manifest) =
            serde_json::from_slice::<crate::syncback::relocation::RelayoutManifest>(&bytes)
        else {
            // The legacy recovery pass preserves unreadable manifests unchanged.
            continue;
        };
        manifest.validate_package(vfs, &folder)?;
        let has_package_evidence = manifest.package.is_some();
        for (original, backup) in manifest.entries {
            if !original.starts_with(root)
                || original
                    .components()
                    .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
                || Path::new(&backup).components().count() != 1
                || !matches!(
                    Path::new(&backup).components().next(),
                    Some(Component::Normal(_))
                )
            {
                return Err(failure(
                    &folder,
                    "Legacy relayout contains an escaping or nonnormalized path",
                ));
            }
            let Some(parent) = original.parent() else {
                return Err(failure(&folder, "Relayout original has no parent"));
            };
            if vfs.canonicalize(parent).with_not_found()?.as_deref() != Some(parent) {
                return Err(failure(
                    &folder,
                    "Relayout original parent is missing or noncanonical",
                ));
            }
            if let Some(packages) = packages {
                if !has_package_evidence
                    && (packages.is_local_source(&original)
                        || packages.blocked(vfs, &original, true).is_some())
                {
                    return Err(failure(
                        &folder,
                        "Legacy relayout has no durable package ownership witness",
                    ));
                }
            }
        }
    }
    Ok(())
}

impl ServeSession {
    /// Start a serve session with the legacy, client-selected live-sync behavior.
    pub fn new<P: AsRef<Path>>(vfs: Vfs, start_path: P) -> Result<Self, ServeSessionError> {
        Self::new_with_pool(vfs, start_path, None)
    }

    /// Start a serve session with a fixed live-sync policy. `None` preserves the
    /// behavior of ordinary manual sessions that do not specify a policy.
    pub fn new_with_sync_direction<P: AsRef<Path>>(
        vfs: Vfs,
        start_path: P,
        sync_direction: Option<SyncDirection>,
    ) -> Result<Self, ServeSessionError> {
        Self::new_with_pool_and_sync_direction(vfs, start_path, None, sync_direction)
    }

    pub fn sync_direction(&self) -> Option<SyncDirection> {
        self.sync_direction
    }

    pub fn new_with_forward_sync_policy<P: AsRef<Path>>(
        vfs: Vfs,
        start_path: P,
        sync_direction: Option<SyncDirection>,
        policy: Option<ForwardSyncPolicy>,
    ) -> Result<Self, ServeSessionError> {
        if policy.is_some() && sync_direction != Some(SyncDirection::FsToStudio) {
            return Err(anyhow::anyhow!(
                "Protected forward sync requires an explicit fs-to-studio direction"
            )
            .into());
        }
        if policy.as_ref().is_some_and(|policy| {
            !policy.excluded_children.is_empty() && !policy.require_initial_confirmation
        }) {
            return Err(anyhow::anyhow!(
                "Protected Studio children require explicit initial confirmation"
            )
            .into());
        }
        let Some(mut policy) = policy else {
            return Self::new_with_sync_direction(vfs, start_path, sync_direction);
        };
        let mut excluded_children = Vec::new();
        for exclusion in policy.excluded_children {
            if !excluded_children.contains(&exclusion) {
                excluded_children.push(exclusion);
            }
        }
        policy.excluded_children = excluded_children;
        Self::new_with_options(
            vfs,
            start_path,
            None,
            sync_direction,
            false,
            StartupRecovery::Recover,
            Some(policy),
        )
    }

    pub fn forward_sync_policy(&self) -> Option<&ForwardSyncPolicy> {
        self.message_queue.forward_sync_policy()
    }

    pub(crate) fn validate_forward_tree(&self, tree: &RojoTree) -> anyhow::Result<()> {
        self.message_queue.validate_forward_tree(tree)
    }

    pub(crate) fn new_with_pool<P: AsRef<Path>>(
        vfs: Vfs,
        start_path: P,
        pool: Option<Arc<rayon::ThreadPool>>,
    ) -> Result<Self, ServeSessionError> {
        Self::new_with_pool_and_sync_direction(vfs, start_path, pool, None)
    }

    pub(crate) fn new_for_document<P: AsRef<Path>>(
        vfs: Vfs,
        start_path: P,
    ) -> Result<Self, ServeSessionError> {
        Self::new_with_options(
            vfs,
            start_path,
            None,
            None,
            true,
            StartupRecovery::Recover,
            None,
        )
    }

    /// Like [`Self::new_for_document`], but refuses to start while recovery is pending
    /// instead of recovering, since recovery writes to the project.
    pub(crate) fn new_for_document_plan<P: AsRef<Path>>(
        vfs: Vfs,
        start_path: P,
    ) -> Result<Self, ServeSessionError> {
        Self::new_with_options(
            vfs,
            start_path,
            None,
            None,
            true,
            StartupRecovery::RefusePending,
            None,
        )
    }

    pub(crate) fn document_baseline(&self) -> &memofs::VfsObservation {
        self.document_baseline
            .as_ref()
            .expect("Document syncback requires an observed session")
    }

    fn new_with_pool_and_sync_direction<P: AsRef<Path>>(
        vfs: Vfs,
        start_path: P,
        pool: Option<Arc<rayon::ThreadPool>>,
        sync_direction: Option<SyncDirection>,
    ) -> Result<Self, ServeSessionError> {
        Self::new_with_options(
            vfs,
            start_path,
            pool,
            sync_direction,
            false,
            StartupRecovery::Recover,
            None,
        )
    }

    fn new_with_options<P: AsRef<Path>>(
        vfs: Vfs,
        start_path: P,
        pool: Option<Arc<rayon::ThreadPool>>,
        sync_direction: Option<SyncDirection>,
        observe_document: bool,
        recovery: StartupRecovery,
        forward_sync_policy: Option<ForwardSyncPolicy>,
    ) -> Result<Self, ServeSessionError> {
        let start_time = Instant::now();
        let requested_path = start_path.as_ref();
        let start_path = match vfs.canonicalize(requested_path) {
            Ok(path) => path,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && Project::is_project_file(requested_path) =>
            {
                vfs.canonicalize(requested_path.parent().unwrap())?
                    .join(requested_path.file_name().unwrap())
            }
            Err(error) => return Err(error.into()),
        };
        let start_path = start_path.as_path();

        log::trace!("Starting new ServeSession at path {}", start_path.display());

        let root_project = Arc::new(Project::load_initial_project(&vfs, start_path)?);
        // Establish package authority before recovery can touch original sources.
        // Replacement journals additionally verify their durable generation witness;
        // missing or stale provenance never grants rollback ownership.
        let package_sources =
            crate::package_sources::PackageSources::load(&vfs, root_project.folder_location())?;
        match recovery {
            StartupRecovery::Recover => {
                preflight_startup_recovery(&vfs, &root_project, package_sources.as_ref())?;
                crate::syncback::relocation::recover_relocations(&vfs, &root_project)?;
                crate::syncback::relocation::recover_relayouts(&vfs, &root_project)?;
            }
            StartupRecovery::RefusePending => {
                refuse_pending_recovery(&vfs, &root_project)?;
            }
        }
        // Capture the exact reads used by the authoritative tree, after recovery.
        if observe_document {
            vfs.begin_observation()?;
        }
        // A document transaction may have restored the root project itself.
        let root_project = Arc::new(Project::load_initial_project(&vfs, start_path)?);
        let checkpoint_identity = vfs.canonicalize(&root_project.file_location)?.to_path_buf();
        if observe_document {
            // Root-level output absence needs membership evidence, not a recursive
            // repository snapshot that would read ignored or private payloads.
            let folder = root_project.folder_location();
            vfs.metadata(folder)?;
            vfs.canonicalize(folder)?;
            vfs.read_dir(folder)?.collect::<io::Result<Vec<_>>>()?;
        }

        let mut tree = RojoTree::new(InstanceSnapshot::new());

        let root_id = tree.get_root_id();

        let mut instance_context =
            InstanceContext::with_emit_legacy_scripts(root_project.emit_legacy_scripts);

        // Journals are private server state, never source instances.
        instance_context.set_reserved_cache_path(root_project.folder_location().join(".rojo"));
        instance_context.omit_import_witness = sync_direction == Some(SyncDirection::FsToStudio);

        // Ordinary application recovery can restore manifests. Use the final
        // filesystem state rather than keeping a pre-recovery ownership snapshot.
        instance_context.package_sources =
            crate::package_sources::PackageSources::load(&vfs, root_project.folder_location())?
                .map(Arc::new);

        log::trace!("Generating snapshot of instances from VFS");
        let load = || snapshot_from_vfs(&instance_context, &vfs, start_path);
        let mut snapshot = match &pool {
            Some(pool) => pool.install(load),
            None => load(),
        }?;
        if let Some(snapshot) = &mut snapshot {
            // Use the expanded snapshot, not only explicit project nodes. This
            // includes nested default projects and referenced top-level projects.
            let require_context = build_require_context(snapshot, root_project.folder_location())?;
            crate::snapshot_middleware::prepare_requires(snapshot, &vfs, &require_context)?;
        }

        let document_baseline = if observe_document {
            let root = root_project.folder_location();
            let globs = root_project
                .syncback_rules
                .as_ref()
                .map(|rules| rules.compile_globs())
                .transpose()?;
            // Explicit file mounts need their managed parents' shallow membership for
            // suffix changes. Never descend into siblings or read their payloads.
            let mut parents = std::collections::BTreeSet::new();
            for path in vfs.observation_paths()? {
                // Lexical ancestors of `..` aliases are not real managed parents.
                if path.components().any(|part| {
                    matches!(
                        part,
                        std::path::Component::ParentDir | std::path::Component::CurDir
                    )
                }) {
                    continue;
                }
                for parent in path.ancestors().skip(1) {
                    if !parent.starts_with(root) {
                        break;
                    }
                    if !parent.starts_with(root.join(".rojo"))
                        && !parent.starts_with(root.join(".git"))
                        && crate::syncback::is_valid_path(&globs, root, parent)
                    {
                        parents.insert(parent.to_owned());
                    }
                }
            }
            for parent in parents {
                vfs.metadata(&parent)?;
                vfs.canonicalize(&parent)?;
                vfs.read_dir(&parent)?.collect::<io::Result<Vec<_>>>()?;
            }
            // LFS may update an attributes file that is not itself a source instance.
            // Capture only this declared companion in already-observed directories.
            for directory in vfs.observation_directories()? {
                let attributes = directory.join(".gitattributes");
                if directory.starts_with(root)
                    && !directory.starts_with(root.join(".rojo"))
                    && !directory.starts_with(root.join(".git"))
                    && crate::syncback::is_valid_path(&globs, root, &attributes)
                {
                    vfs.read(attributes).with_not_found()?;
                }
            }
            let baseline = vfs
                .finish_observation()?
                .excluding_validation_subtree(root_project.folder_location().join(".rojo"));
            baseline.validate(&vfs)?;
            Some(baseline)
        } else {
            None
        };

        log::trace!("Computing initial patch set");
        let patch_set = compute_patch_set(snapshot, &tree, root_id);

        log::trace!("Applying initial patch set");
        apply_patch_set(&mut tree, patch_set);

        if let Some(policy) = &forward_sync_policy {
            policy.validate_tree(&tree)?;
        }
        let session_id = SessionId::new();
        let mut message_queue = if sync_direction == Some(SyncDirection::FsToStudio) {
            MessageQueue::filesystem_to_studio()
        } else {
            MessageQueue::new()
        };

        // Install the guard before the watcher can publish even its first revision.
        message_queue.set_forward_sync_policy(forward_sync_policy);
        let tree = Arc::new(Mutex::new(tree));
        let message_queue = Arc::new(message_queue);
        let vfs = Arc::new(vfs);

        let (tree_mutation_sender, tree_mutation_receiver) = crossbeam_channel::unbounded();

        log::trace!("Starting ChangeProcessor");
        let change_processor = ChangeProcessor::start(
            Arc::clone(&tree),
            Arc::clone(&vfs),
            Arc::clone(&message_queue),
            tree_mutation_receiver,
            pool,
            Arc::clone(&root_project),
            sync_direction,
        );

        Ok(Self {
            change_processor,
            start_time,
            session_id,
            sync_direction,
            root_project,
            document_baseline,
            checkpoint_identity,
            checkpoint_gate: Mutex::new(()),
            tree,
            message_queue,
            tree_mutation_sender,
            vfs,
            export_jobs: Arc::default(),
        })
    }

    pub(crate) fn export_jobs(&self) -> Arc<crate::web::export::ExportJobs> {
        Arc::clone(&self.export_jobs)
    }

    pub fn tree_handle(&self) -> Arc<Mutex<RojoTree>> {
        Arc::clone(&self.tree)
    }

    pub fn tree(&self) -> MutexGuard<'_, RojoTree> {
        self.tree.lock().unwrap()
    }

    pub fn tree_mutation_sender(&self) -> Sender<TreeMutation> {
        self.tree_mutation_sender.clone()
    }

    #[allow(unused)]
    pub fn vfs(&self) -> &Vfs {
        &self.vfs
    }

    pub fn message_queue(&self) -> &MessageQueue {
        &self.message_queue
    }

    pub fn session_id(&self) -> SessionId {
        self.session_id
    }

    pub fn project_name(&self) -> &str {
        self.root_project
            .name
            .as_ref()
            .expect("all top-level projects must have their name set")
    }

    pub fn project_port(&self) -> Option<u16> {
        self.root_project.serve_port
    }

    pub fn place_id(&self) -> Option<u64> {
        self.root_project.place_id
    }

    pub fn game_id(&self) -> Option<u64> {
        self.root_project.game_id
    }

    pub fn start_time(&self) -> Instant {
        self.start_time
    }

    pub fn serve_place_ids(&self) -> Option<&HashSet<u64>> {
        self.root_project.serve_place_ids.as_ref()
    }

    pub fn blocked_place_ids(&self) -> Option<&HashSet<u64>> {
        self.root_project.blocked_place_ids.as_ref()
    }

    pub fn serve_address(&self) -> Option<IpAddr> {
        self.root_project.serve_address
    }

    pub fn serve_allowed_hosts(&self) -> &[String] {
        &self.root_project.serve_allowed_hosts
    }

    pub fn root_dir(&self) -> &Path {
        self.root_project.folder_location()
    }

    pub(crate) fn checkpoint_identity(&self) -> &Path {
        &self.checkpoint_identity
    }

    /// Hold only around synchronous checkpoint I/O, after body reads and tree capture.
    /// Declare before opening a Store so that the Store drops before this guard.
    pub(crate) fn checkpoint_gate(&self) -> MutexGuard<'_, ()> {
        self.checkpoint_gate.lock().unwrap()
    }

    pub fn root_project(&self) -> &Project {
        &self.root_project
    }

    pub(crate) fn current_project(&self) -> Arc<Project> {
        self.change_processor.current_project()
    }
}

#[derive(Debug, Error)]
pub enum ServeSessionError {
    #[error(transparent)]
    Io {
        #[from]
        source: io::Error,
    },

    #[error(transparent)]
    Project {
        #[from]
        source: ProjectError,
    },

    #[error(transparent)]
    Other {
        #[from]
        source: anyhow::Error,
    },
}

#[profiling::function]
pub(crate) fn build_require_context(
    snapshot: &InstanceSnapshot,
    root: &Path,
) -> anyhow::Result<Arc<RequireContext>> {
    Ok(Arc::new(RequireContext::new(
        root.to_path_buf(),
        extract_path_mappings(snapshot, root)?,
        snapshot.class_name == "DataModel",
    )))
}

#[profiling::function]
pub(crate) fn build_require_context_from_tree(
    tree: &RojoTree,
    root: &Path,
) -> anyhow::Result<Arc<RequireContext>> {
    // Every move rebuilds these mappings from the whole tree, so the shallow levels
    // walk their children in parallel. Results are concatenated in child order,
    // which keeps exactly the sequential depth-first order the normalization relies
    // on for mappings that share a path.
    const PARALLEL_DEPTH: usize = 4;
    fn walk(
        tree: &RojoTree,
        id: rbx_dom_weak::types::Ref,
        dm: &mut Vec<String>,
        mappings: &mut Vec<(PathBuf, Vec<String>)>,
    ) {
        use rayon::prelude::*;
        let instance = tree.get_instance(id).unwrap();
        for path in instance.metadata().watch_paths() {
            mappings.push((path.to_path_buf(), dm.clone()));
        }
        if dm.len() < PARALLEL_DEPTH && instance.children().len() > 1 {
            let nested: Vec<_> = instance
                .children()
                .par_iter()
                .map(|child| {
                    let mut dm = dm.clone();
                    dm.push(tree.get_instance(*child).unwrap().name().to_owned());
                    let mut nested = Vec::new();
                    walk(tree, *child, &mut dm, &mut nested);
                    nested
                })
                .collect();
            mappings.extend(nested.into_iter().flatten());
            return;
        }
        for child in instance.children() {
            dm.push(tree.get_instance(*child).unwrap().name().to_owned());
            walk(tree, *child, dm, mappings);
            dm.pop();
        }
    }
    let mut mappings = Vec::new();
    {
        profiling::scope!("Rojo require mappings tree traversal");
        walk(tree, tree.get_root_id(), &mut Vec::new(), &mut mappings);
    }
    Ok(Arc::new(RequireContext::new(
        root.to_path_buf(),
        normalize_path_mappings(mappings, root, &tree.root().metadata().context)?,
        tree.root().class_name() == "DataModel",
    )))
}

/// Recursively extracts `$path` mappings from the project tree.
/// Each entry maps a normalized absolute filesystem path to the DataModel path segments
/// leading to that node, including mounts outside the project file's directory.
///
/// For example, given:
/// ```json
/// { "Packages": { "$path": "Packages" },
///   "Plugin": { "$path": "Source/Plugin" } }
/// ```
/// This produces:
/// - `("<project-root>/Packages", ["Packages"])`
/// - `("<project-root>/Source/Plugin", ["Plugin"])`
fn extract_path_mappings(
    snapshot: &InstanceSnapshot,
    root: &Path,
) -> anyhow::Result<Vec<(PathBuf, Vec<String>)>> {
    let mut mappings = Vec::new();
    fn walk(
        snapshot: &InstanceSnapshot,
        dm: &mut Vec<String>,
        mappings: &mut Vec<(PathBuf, Vec<String>)>,
    ) {
        for path in snapshot.metadata.watch_paths() {
            mappings.push((path.to_path_buf(), dm.clone()));
        }
        for child in &snapshot.children {
            dm.push(child.name.to_string());
            walk(child, dm, mappings);
            dm.pop();
        }
    }
    {
        profiling::scope!("Rojo require mappings snapshot traversal");
        walk(snapshot, &mut Vec::new(), &mut mappings);
    }
    normalize_path_mappings(mappings, root, &snapshot.metadata.context)
}

fn normalize_path_mappings(
    mappings: Vec<(PathBuf, Vec<String>)>,
    root: &Path,
    context: &InstanceContext,
) -> anyhow::Result<Vec<(PathBuf, Vec<String>)>> {
    profiling::scope!("Rojo require mappings normalization");
    use rayon::prelude::*;
    let mut decorated: Vec<_> = mappings
        .into_iter()
        .map(|(path, target)| {
            let path = crate::package_sources::normalize(&root.join(path));
            (path.components().count(), (path, target))
        })
        .collect();
    // Stable, like `sort_by`, so mappings sharing a path keep their tree order.
    decorated
        .par_sort_by(|(a_depth, a), (b_depth, b)| b_depth.cmp(a_depth).then_with(|| a.0.cmp(&b.0)));
    let mut mappings: Vec<_> = decorated.into_iter().map(|(_, mapping)| mapping).collect();
    mappings.dedup();
    if let Some(packages) = &context.package_sources {
        for pair in mappings.windows(2) {
            if pair[0].0 == pair[1].0 && packages.is_local_source(&root.join(&pair[0].0)) {
                anyhow::bail!("Local package source {} is mounted more than once. Remove the duplicate source mount instead of creating divergent module identities", pair[0].0.display());
            }
        }
    }
    Ok(mappings)
}

#[cfg(test)]
mod test {
    use super::*;

    use memofs::StdBackend;

    fn forward_policy() -> ForwardSyncPolicy {
        ForwardSyncPolicy {
            excluded_children: vec!["ServerStorage/PrivateSettings".parse().unwrap()],
            require_initial_confirmation: true,
        }
    }

    #[test]
    fn forward_policy_preserves_only_exact_direct_children() {
        let nested = InstanceSnapshot::new()
            .name("Public")
            .class_name("Folder")
            .children(vec![InstanceSnapshot::new()
                .name("PrivateSettings")
                .class_name("Folder")]);
        let storage = InstanceSnapshot::new()
            .name("ServerStorage")
            .class_name("ServerStorage")
            .children(vec![nested]);
        let public = RojoTree::new(
            InstanceSnapshot::new()
                .class_name("DataModel")
                .children(vec![storage.clone()]),
        );
        forward_policy().validate_tree(&public).unwrap();

        let overlap = RojoTree::new(InstanceSnapshot::new().class_name("DataModel").children(
            vec![storage.clone().children(vec![InstanceSnapshot::new()
                    .name("PrivateSettings")
                    .class_name("Folder")])],
        ));
        assert!(forward_policy().validate_tree(&overlap).is_err());
        let ambiguous = RojoTree::new(
            InstanceSnapshot::new()
                .class_name("DataModel")
                .children(vec![storage.clone(), storage]),
        );
        assert!(forward_policy().validate_tree(&ambiguous).is_err());
        let missing = RojoTree::new(InstanceSnapshot::new().class_name("DataModel"));
        assert!(forward_policy().validate_tree(&missing).is_err());
        let spoofed = RojoTree::new(InstanceSnapshot::new().class_name("DataModel").children(
            vec![InstanceSnapshot::new()
                    .name("ServerStorage")
                    .class_name("Folder")],
        ));
        assert!(forward_policy().validate_tree(&spoofed).is_err());
    }

    #[tokio::test]
    async fn forward_policy_rejects_repaired_history_before_a_lagging_subscriber_reads_it() {
        use memofs::{InMemoryFs, VfsEvent, VfsSnapshot};
        let mut backend = InMemoryFs::new();
        let project = |class: &str| {
            VfsSnapshot::file(
                serde_json::json!({
                    "name": "Protected",
                    "tree": {
                        "$className": class,
                        "ServerStorage": { "$className": "ServerStorage" }
                    }
                })
                .to_string(),
            )
        };
        backend
            .load_snapshot("/root/serve.project.json", project("DataModel"))
            .unwrap();
        let session = ServeSession::new_with_forward_sync_policy(
            Vfs::new(backend.clone()),
            "/root/serve.project.json",
            Some(SyncDirection::FsToStudio),
            Some(forward_policy()),
        )
        .unwrap();
        let first_cursor = session.message_queue().cursor();
        for class in ["Folder", "DataModel"] {
            let cursor = session.message_queue().cursor();
            backend
                .load_snapshot("/root/serve.project.json", project(class))
                .unwrap();
            backend.raise_event(VfsEvent::Write("/root/serve.project.json".into()));
            tokio::time::timeout(
                std::time::Duration::from_secs(5),
                session.message_queue().subscribe(cursor),
            )
            .await
            .expect("Filesystem revision was not published")
            .unwrap();
        }
        assert!(session.message_queue().cursor() > first_cursor);
        let tree = session.tree();
        forward_policy().validate_tree(&tree).unwrap();
        assert!(session.validate_forward_tree(&tree).is_err());
    }

    #[test]
    fn forward_confirmation_without_exclusions_accepts_model_projects() {
        let tree = RojoTree::new(InstanceSnapshot::new().class_name("Folder"));
        ForwardSyncPolicy {
            excluded_children: Vec::new(),
            require_initial_confirmation: true,
        }
        .validate_tree(&tree)
        .unwrap();
    }

    #[test]
    fn forward_policy_deduplicates_exclusions_in_first_occurrence_order() {
        use memofs::{InMemoryFs, VfsSnapshot};

        let first: ExcludedStudioChild = "ServerStorage/PrivateSettings".parse().unwrap();
        let second: ExcludedStudioChild = "ServerStorage/Cache".parse().unwrap();
        let mut backend = InMemoryFs::new();
        backend
            .load_snapshot(
                "/root/serve.project.json",
                VfsSnapshot::file(
                    serde_json::json!({
                        "name": "Protected",
                        "tree": {
                            "$className": "DataModel",
                            "ServerStorage": { "$className": "ServerStorage" }
                        }
                    })
                    .to_string(),
                ),
            )
            .unwrap();
        let session = ServeSession::new_with_forward_sync_policy(
            Vfs::new(backend),
            "/root/serve.project.json",
            Some(SyncDirection::FsToStudio),
            Some(ForwardSyncPolicy {
                excluded_children: vec![first.clone(), second.clone(), first.clone()],
                require_initial_confirmation: true,
            }),
        )
        .unwrap();

        assert_eq!(
            session.forward_sync_policy(),
            Some(&ForwardSyncPolicy {
                excluded_children: vec![first, second],
                require_initial_confirmation: true,
            })
        );
        assert_eq!(session.sync_direction(), Some(SyncDirection::FsToStudio));
    }

    #[test]
    fn forward_policy_requires_fixed_direction_before_project_access() {
        for direction in [
            None,
            Some(SyncDirection::StudioToFs),
            Some(SyncDirection::Bidirectional),
        ] {
            let failure = ServeSession::new_with_forward_sync_policy(
                Vfs::new(memofs::InMemoryFs::new()),
                "/missing.project.json",
                direction,
                Some(forward_policy()),
            )
            .err()
            .expect("Unsafe direction must be refused");
            assert!(failure.to_string().contains("explicit fs-to-studio"));
        }
        let mut policy = forward_policy();
        policy.require_initial_confirmation = false;
        let failure = ServeSession::new_with_forward_sync_policy(
            Vfs::new(memofs::InMemoryFs::new()),
            "/missing.project.json",
            Some(SyncDirection::FsToStudio),
            Some(policy),
        )
        .err()
        .expect("Unconfirmed private boundary must be refused");
        assert!(failure
            .to_string()
            .contains("explicit initial confirmation"));
    }

    #[test]
    fn sync_direction_is_fixed_while_independent_filesystem_changes_reconcile() {
        use memofs::{VfsEvent, VfsSnapshot};
        for direction in [None].into_iter().chain(SyncDirection::ALL.map(Some)) {
            let mut imfs = root_mapping_with_reserved_cache();
            let session = ServeSession::new_with_sync_direction(
                Vfs::new(imfs.clone()),
                "/root/serve.project.json",
                direction,
            )
            .unwrap();
            let id = *session
                .tree()
                .get_ids_at_path(Path::new("/root/Code.luau"))
                .iter()
                .next()
                .unwrap();
            assert_eq!(
                session
                    .tree()
                    .get_metadata(id)
                    .unwrap()
                    .import_inputs
                    .is_some(),
                direction != Some(SyncDirection::FsToStudio)
            );
            let cursor = session.message_queue().cursor();
            imfs.load_snapshot("/root/Code.luau", VfsSnapshot::file("return 42"))
                .unwrap();
            imfs.raise_event(VfsEvent::Write("/root/Code.luau".into()));
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
                .block_on(async {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(5),
                        session.message_queue().subscribe(cursor),
                    )
                    .await
                    .expect("Independent filesystem change did not reconcile")
                    .unwrap();
                });
            let tree = session.tree();
            assert_eq!(
                tree.get_instance(id)
                    .unwrap()
                    .properties()
                    .get(&rbx_dom_weak::ustr("Source")),
                Some(&rbx_dom_weak::types::Variant::String("return 42".into()))
            );
            assert_eq!(session.sync_direction(), direction);
            assert_eq!(
                tree.get_metadata(id).unwrap().import_inputs.is_some(),
                direction != Some(SyncDirection::FsToStudio)
            );
            assert!(tree
                .get_metadata(id)
                .unwrap()
                .context
                .import_input_scope
                .0
                .is_none());
            assert_eq!(
                session.message_queue().tracks_writes(),
                direction != Some(SyncDirection::FsToStudio)
            );
        }
    }

    #[test]
    fn worker_retained_source_uses_constructed_session_policy() {
        use crate::{snapshot::PatchUpdate, web::interface::WriteAuthority};
        use memofs::VfsSnapshot;
        use rbx_dom_weak::{types::Variant, ustr};
        for direction in [
            None,
            Some(SyncDirection::Bidirectional),
            Some(SyncDirection::StudioToFs),
        ] {
            let mut imfs = root_mapping_with_reserved_cache();
            let vfs = Vfs::new(imfs.clone());
            vfs.set_watch_enabled(false);
            let session =
                ServeSession::new_with_sync_direction(vfs, "/root/serve.project.json", direction)
                    .unwrap();
            let (id, captured) = {
                let tree = session.tree();
                let id = *tree
                    .get_ids_at_path(Path::new("/root/Code.luau"))
                    .iter()
                    .next()
                    .unwrap();
                session
                    .message_queue()
                    .capture_source_baselines_for(&tree, [id]);
                let Variant::String(source) =
                    &tree.get_instance(id).unwrap().properties()[&ustr("Source")]
                else {
                    panic!("Expected Source");
                };
                (id, source.clone())
            };
            assert_eq!(session.message_queue().cursor(), 0);
            imfs.load_snapshot(
                "/root/Code.luau",
                VfsSnapshot::file("return 'diskSource'\n"),
            )
            .unwrap();
            let (result_sender, result_receiver) = crossbeam_channel::bounded(1);
            session
                .tree_mutation_sender()
                .send(TreeMutation {
                    operation_id: Some("retained-source-save".into()),
                    predecessor: None,
                    source_baselines: [(id, 0)].into_iter().collect(),
                    message_cursor: Some(0),
                    authority: WriteAuthority::Studio,
                    patch_set: crate::snapshot::PatchSet {
                        updated_instances: vec![PatchUpdate {
                            id,
                            changed_name: None,
                            changed_class_name: None,
                            changed_parent: None,
                            changed_properties: [(
                                ustr("Source"),
                                Some(Variant::String(format!("{captured}\n-- native save\n"))),
                            )]
                            .into_iter()
                            .collect(),
                            changed_metadata: None,
                        }],
                        ..crate::snapshot::PatchSet::new()
                    },
                    additions: Default::default(),
                    result_sender,
                })
                .unwrap();
            let (result, _, ack) = result_receiver
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            let studio_only = direction == Some(SyncDirection::StudioToFs);
            assert_eq!(ack.is_some(), studio_only, "{direction:?} {result:?}");
            assert_eq!(result.2.is_empty(), studio_only, "{direction:?} {result:?}");
            assert_eq!(
                std::str::from_utf8(&session.vfs().read("/root/Code.luau").unwrap()).unwrap(),
                if studio_only {
                    format!("{captured}\n-- native save\n")
                } else {
                    "return 'diskSource'\n".into()
                }
            );
        }
    }

    #[test]
    fn legacy_session_constructors_leave_sync_direction_unspecified() {
        let session = ServeSession::new(
            Vfs::new(root_mapping_with_reserved_cache()),
            "/root/serve.project.json",
        )
        .unwrap();
        assert_eq!(session.sync_direction(), None);
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(1)
                .build()
                .unwrap(),
        );
        let pooled = ServeSession::new_with_pool(
            Vfs::new(root_mapping_with_reserved_cache()),
            "/root/serve.project.json",
            Some(pool),
        )
        .unwrap();
        assert_eq!(pooled.sync_direction(), None);
    }

    #[test]
    fn path_mapping_normalization_preserves_eager_ordering_for_all_small_permutations() {
        let entries = [
            (PathBuf::from("a/deep"), vec!["First".to_owned()]),
            (PathBuf::from("b/deep"), vec!["Second".to_owned()]),
            (PathBuf::from("shallow"), vec!["Third".to_owned()]),
            (PathBuf::from("a/deep"), vec!["Alias".to_owned()]),
            (PathBuf::from("a/deep"), vec!["First".to_owned()]),
        ];
        let context = InstanceContext::default();
        let root = Path::new("/root");
        for mut ordinal in 0..120 {
            let mut remaining = entries.to_vec();
            let mut mappings = Vec::new();
            while !remaining.is_empty() {
                let index = ordinal % remaining.len();
                ordinal /= remaining.len();
                mappings.push(remaining.remove(index));
            }
            let mut expected = mappings
                .iter()
                .map(|(path, target)| (root.join(path), target.clone()))
                .collect::<Vec<_>>();
            expected.sort_by(|a, b| {
                b.0.components()
                    .count()
                    .cmp(&a.0.components().count())
                    .then(a.0.cmp(&b.0))
            });
            expected.dedup();
            let actual = normalize_path_mappings(mappings, root, &context).unwrap();
            assert_eq!(actual, expected);
            assert_eq!(
                normalize_path_mappings(actual.clone(), root, &context).unwrap(),
                actual
            );
        }
    }

    #[test]
    fn generated_project_keeps_external_mounts_in_snapshot_and_tree_contexts() {
        use crate::snapshot::InstanceMetadata;

        let root = Path::new("/checkout with spaces/.local/config");
        let external = PathBuf::from("/checkout with spaces/Packages");
        let snapshot = InstanceSnapshot::new()
            .class_name("DataModel")
            .children(vec![InstanceSnapshot::new()
                .name("ReplicatedStorage")
                .class_name("Folder")
                .children(vec![InstanceSnapshot::new()
                    .name("Packages")
                    .class_name("Folder")
                    .metadata(
                        InstanceMetadata::new().relevant_paths(vec![external.clone()]),
                    )])]);
        let expected = vec![(
            external,
            vec!["ReplicatedStorage".into(), "Packages".into()],
        )];
        let context = build_require_context(&snapshot, root).unwrap();
        assert_eq!(context.path_mappings(), expected.as_slice());
        let tree = RojoTree::new(snapshot);
        assert_eq!(
            build_require_context_from_tree(&tree, root).unwrap(),
            context
        );
    }

    #[test]
    fn borrowed_require_context_matches_snapshot_mappings() {
        use crate::snapshot::InstanceMetadata;

        for class_name in ["DataModel", "Folder", "ModuleScript"] {
            let root = Path::new("/root");
            let mut util_metadata = InstanceMetadata::new().relevant_paths(vec![
                root.join("Source/Shared/Util.luau"),
                root.join("Source/Shared/Util.meta.json"),
                PathBuf::from("/outside/Util.luau"),
            ]);
            util_metadata.installed_paths = vec![
                root.join("Packages/Util.luau"),
                root.join("Packages/Util.luau"),
            ];
            let snapshot = InstanceSnapshot::new()
                .name("RootNameIsNotAMappingSegment")
                .class_name(class_name)
                .metadata(
                    InstanceMetadata::new().relevant_paths(vec![root.join("default.project.json")]),
                )
                .children(vec![
                    InstanceSnapshot::new()
                        .name("Shared")
                        .class_name("Folder")
                        .metadata(
                            InstanceMetadata::new()
                                .relevant_paths(vec![root.join("Source/Shared")]),
                        )
                        .children(vec![InstanceSnapshot::new()
                            .name("Util")
                            .class_name("ModuleScript")
                            .metadata(util_metadata)
                            .property("Source", "return 42")]),
                    InstanceSnapshot::new()
                        .name("Other")
                        .class_name("Folder")
                        .metadata(InstanceMetadata::new().relevant_paths(vec![root.join("Other")])),
                ]);
            let expected = build_require_context(&snapshot, root).unwrap();
            let tree = RojoTree::new(snapshot);
            let actual = build_require_context_from_tree(&tree, root).unwrap();
            assert_eq!(actual, expected);
            assert_eq!(actual.datamodel, class_name == "DataModel");
            assert_eq!(actual.project_root, root);
            assert_eq!(
                actual.path_mappings(),
                vec![
                    (
                        root.join("Source/Shared/Util.luau"),
                        vec!["Shared".into(), "Util".into()]
                    ),
                    (
                        root.join("Source/Shared/Util.meta.json"),
                        vec!["Shared".into(), "Util".into()]
                    ),
                    (
                        root.join("Packages/Util.luau"),
                        vec!["Shared".into(), "Util".into()]
                    ),
                    (root.join("Source/Shared"), vec!["Shared".into()]),
                    (
                        PathBuf::from("/outside/Util.luau"),
                        vec!["Shared".into(), "Util".into()]
                    ),
                    (root.join("Other"), vec!["Other".into()]),
                    (root.join("default.project.json"), vec![]),
                ]
            );
            assert_eq!(
                build_require_context_from_tree(&tree, root).unwrap(),
                actual
            );
        }
    }

    #[test]
    fn borrowed_require_context_rejects_duplicate_local_package_mappings() {
        use crate::{package_sources::PackageSources, snapshot::InstanceMetadata};
        use memofs::{InMemoryFs, VfsSnapshot};

        let root = Path::new("/root");
        let mut backend = InMemoryFs::new();
        backend
            .load_snapshot(
                root,
                VfsSnapshot::dir([
                    (
                        "wally.toml",
                        VfsSnapshot::file("[dependencies]\nLibrary = \"^Local/Library\"\n"),
                    ),
                    (
                        "Local",
                        VfsSnapshot::dir([(
                            "Library",
                            VfsSnapshot::dir([("wally.toml", VfsSnapshot::file(""))]),
                        )]),
                    ),
                ]),
            )
            .unwrap();
        let packages = PackageSources::load(&Vfs::new(backend), root)
            .unwrap()
            .unwrap();
        assert!(packages.is_local_source(&root.join("Local/Library")));
        let mut metadata = InstanceMetadata::new();
        metadata.context.package_sources = Some(Arc::new(packages));
        let snapshot = InstanceSnapshot::new()
            .class_name("Folder")
            .metadata(metadata)
            .children(
                ["First", "Second"]
                    .into_iter()
                    .map(|name| {
                        InstanceSnapshot::new()
                            .name(name)
                            .class_name("Folder")
                            .metadata(
                                InstanceMetadata::new()
                                    .relevant_paths(vec![root.join("Local/Library")]),
                            )
                    })
                    .collect::<Vec<_>>(),
            );
        let expected = build_require_context(&snapshot, root).unwrap_err();
        let tree = RojoTree::new(snapshot);
        let actual = build_require_context_from_tree(&tree, root).unwrap_err();
        assert_eq!(actual.to_string(), expected.to_string());
        assert!(actual.to_string().contains("mounted more than once"));
    }

    fn root_mapping_with_reserved_cache() -> memofs::InMemoryFs {
        use memofs::{InMemoryFs, VfsSnapshot};
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot(
            "/root",
            VfsSnapshot::dir([
                (
                    "serve.project.json",
                    VfsSnapshot::file(
                        r#"{
                            "name": "CacheTest",
                            "globIgnorePaths": ["!*", "serve.project.json"],
                            "tree": { "$path": "." }
                        }"#,
                    ),
                ),
                (
                    ".rojo",
                    VfsSnapshot::dir([("intent.json", VfsSnapshot::file("invalid JSON"))]),
                ),
                ("Code.luau", VfsSnapshot::file("return 1")),
                (
                    ".rojo-backup",
                    VfsSnapshot::dir([("Backup.luau", VfsSnapshot::file("return {}"))]),
                ),
                (
                    "Source",
                    VfsSnapshot::dir([(
                        ".rojo",
                        VfsSnapshot::dir([("Nested.luau", VfsSnapshot::file("return {}"))]),
                    )]),
                ),
            ]),
        )
        .unwrap();
        imfs
    }

    #[test]
    fn root_mapping_cannot_reinclude_reserved_cache_with_ignore_negation() {
        let session = ServeSession::new(
            Vfs::new(root_mapping_with_reserved_cache()),
            "/root/serve.project.json",
        )
        .unwrap();
        let tree = session.tree();
        let mut children: Vec<_> = tree
            .root()
            .children()
            .iter()
            .map(|id| tree.get_instance(*id).unwrap().name())
            .collect();
        children.sort();
        assert_eq!(children, [".rojo-backup", "Code", "Source"]);
        for path in [
            "/root/Code.luau",
            "/root/.rojo-backup/Backup.luau",
            "/root/Source/.rojo/Nested.luau",
        ] {
            assert!(!tree.get_ids_at_path(Path::new(path)).is_empty(), "{path}");
        }
        assert!(tree.get_ids_at_path(Path::new("/root/.rojo")).is_empty());
        assert!(tree
            .get_metadata(tree.get_root_id())
            .unwrap()
            .context
            .is_reserved_path(Path::new("/root/.rojo/intent.json")));
    }

    #[test]
    fn watch_reload_keeps_reserved_cache_excluded_while_normal_source_changes() {
        use memofs::{VfsEvent, VfsSnapshot};
        let mut imfs = root_mapping_with_reserved_cache();
        let session =
            ServeSession::new(Vfs::new(imfs.clone()), "/root/serve.project.json").unwrap();
        let cursor = session.message_queue().cursor();
        imfs.load_snapshot(
            "/root/.rojo/another.json",
            VfsSnapshot::file("invalid JSON"),
        )
        .unwrap();
        imfs.raise_event(VfsEvent::Create("/root/.rojo/another.json".into()));
        // A root directory reload must skip the cache and still reconcile source changes.
        imfs.load_snapshot("/root/Code.luau", VfsSnapshot::file("return 42"))
            .unwrap();
        imfs.raise_event(VfsEvent::Write("/root/Code.luau".into()));
        imfs.raise_event(VfsEvent::Write("/root".into()));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                let mut cursor = cursor;
                loop {
                    let (next_cursor, _) = session.message_queue().subscribe(cursor).await.unwrap();
                    cursor = next_cursor;
                    let tree = session.tree();
                    assert!(tree.get_ids_at_path(Path::new("/root/.rojo")).is_empty());
                    let ids = tree.get_ids_at_path(Path::new("/root/Code.luau"));
                    let code = tree.get_instance(*ids.iter().next().unwrap()).unwrap();
                    if code.properties().get(&rbx_dom_weak::ustr("Source"))
                        == Some(&rbx_dom_weak::types::Variant::String("return 42".into()))
                    {
                        break;
                    }
                }
            })
            .await
            .expect("Normal source watch reload timed out");
        });
    }

    #[test]
    fn watch_reload_keeps_build_pool_and_discovers_new_initializer() {
        use memofs::{InMemoryFs, VfsEvent, VfsSnapshot};
        for workers in [1, 4] {
            let mut imfs = InMemoryFs::new();
            imfs.load_snapshot(
                "/root",
                VfsSnapshot::dir([
                    (
                        "default.project.json",
                        VfsSnapshot::file(
                            r#"{ "name": "WatchTest", "tree": { "$path": "Source" } }"#,
                        ),
                    ),
                    (
                        "Source",
                        VfsSnapshot::dir((0..16).map(|index| {
                            (
                                format!("Child{index:02}.luau"),
                                VfsSnapshot::file("return 1"),
                            )
                        })),
                    ),
                ]),
            )
            .unwrap();
            let pool = Arc::new(
                rayon::ThreadPoolBuilder::new()
                    .num_threads(workers)
                    .build()
                    .unwrap(),
            );
            let session = ServeSession::new_with_pool(
                Vfs::new(imfs.clone()),
                "/root",
                Some(Arc::clone(&pool)),
            )
            .unwrap();
            assert_eq!(Arc::strong_count(&pool), 2);
            let cursor = session.message_queue().cursor();
            imfs.load_snapshot("/root/Source/init.luau", VfsSnapshot::file("return 42"))
                .unwrap();
            imfs.raise_event(VfsEvent::Create("/root/Source/init.luau".into()));
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap();
            runtime.block_on(async {
                tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    session.message_queue().subscribe(cursor),
                )
                .await
                .expect("Watch reload timed out")
                .unwrap();
            });
            let tree = session.tree();
            assert_eq!(tree.inner().root().class.as_str(), "ModuleScript");
            assert_eq!(tree.inner().root().children().len(), 16);
            drop(tree);
            drop(session);
            assert_eq!(Arc::strong_count(&pool), 1);
        }
    }

    #[test]
    fn relocation_recovery_precedes_the_initial_snapshot_and_invalidates_cached_paths() {
        use memofs::{InMemoryFs, VfsSnapshot};
        let mut backend = InMemoryFs::new();
        backend
            .load_snapshot(
                "/project",
                VfsSnapshot::dir([
                    (
                        "default.project.json",
                        VfsSnapshot::file(r#"{"name":"Test","tree":{"$path":"Source"}}"#),
                    ),
                    (
                        "Source",
                        VfsSnapshot::dir([("Code.luau", VfsSnapshot::file("return 42"))]),
                    ),
                ]),
            )
            .unwrap();
        let vfs = Vfs::new(backend);
        vfs.set_watch_enabled(false);
        let source = PathBuf::from("/project/Source/Code.luau");
        let destination = PathBuf::from("/project/Source/Renamed.luau");
        let expected = vfs.snapshot_tree(&source).unwrap();
        vfs.read(&source).unwrap();
        vfs.read_dir("/project/Source").unwrap();
        let journal = PathBuf::from("/project/.rojo/relocations/interrupted");
        vfs.create_dir_all(&journal).unwrap();
        let relocation = crate::syncback::relocation_transaction::Relocation {
            source: source.clone(),
            destination: destination.clone(),
            expected: expected.clone(),
        };
        vfs.write(
            journal.join("intent.json"),
            serde_json::to_vec(&serde_json::json!({
                "version": 1, "moves": [relocation]
            }))
            .unwrap(),
        )
        .unwrap();
        vfs.move_no_replace(&source, &journal.join("stage-0"), &expected)
            .unwrap();
        let session = ServeSession::new(vfs, "/project").unwrap();
        let tree = session.tree();
        let child = tree.get_instance(tree.root().children()[0]).unwrap();
        assert_eq!(child.name(), "Code");
        assert_eq!(
            child.properties().get(&rbx_dom_weak::ustr("Source")),
            Some(&rbx_dom_weak::types::Variant::String("return 42".into()))
        );
        assert!(!tree.get_ids_at_path(&source).is_empty());
        assert!(tree.get_ids_at_path(&destination).is_empty());
        assert!(session.vfs().metadata(&journal).is_err());
    }

    #[test]
    fn tree_is_keyed_by_canonical_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("default.project.json"),
            r#"{ "name": "test", "tree": { "$className": "Folder" } }"#,
        )
        .unwrap();

        // `std::fs::canonicalize` yields a verbatim path on Windows.
        // On other platforms it simply resolves the path (e.g. symlinks),
        // which the session must also handle.
        let start_path = std::fs::canonicalize(dir.path()).unwrap();

        let vfs = Vfs::new(StdBackend::new().unwrap());
        let session = ServeSession::new(vfs, &start_path).unwrap();

        let project_file = start_path.join("default.project.json");
        let canonical = session.vfs().canonicalize(&project_file).unwrap();

        assert!(
            !session.tree().get_ids_at_path(&canonical).is_empty(),
            "project file {} should be tracked in the tree under its canonical \
             path {}, matching what the watcher reports",
            project_file.display(),
            canonical.display(),
        );
    }
}
