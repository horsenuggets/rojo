use std::{
    io::{BufWriter, Write},
    mem::forget,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};

use anyhow::{bail, Context};
use clap::{CommandFactory, Parser};
use fs_err::File;
use memofs::Vfs;
use roblox_install::RobloxStudio;
use termcolor::BufferWriter;
use tokio::runtime::Runtime;

use crate::{serve_session::ServeSession, snapshot::RojoTree};

use super::{display, resolve_path, ColorChoice};

const UNKNOWN_OUTPUT_KIND_ERR: &str = "Could not detect what kind of file to build. \
                                       Expected output file to end in .rbxl, .rbxlx, .rbxm, or .rbxmx.";
const UNKNOWN_PLUGIN_KIND_ERR: &str = "Could not detect what kind of file to build. \
                                       Expected plugin file to end in .rbxm or .rbxmx.";

/// Generates a model or place file from the Rojo+ project.
#[derive(Debug, Parser)]
pub struct BuildCommand {
    /// Path to the project to build. Defaults to the current directory.
    #[clap(default_value = "")]
    pub project: PathBuf,

    /// Where to output the result.
    ///
    /// Should end in .rbxm, .rbxl, .rbxmx, or .rbxlx.
    #[clap(long, short, conflicts_with = "plugin")]
    pub output: Option<PathBuf>,

    /// Alternative to the output flag that outputs the result in the local plugins folder.
    ///
    /// Should end in .rbxm or .rbxl.
    #[clap(long, short, conflicts_with = "output")]
    pub plugin: Option<PathBuf>,

    /// Maximum number of workers used to load the project.
    #[clap(long, short = 'j')]
    pub jobs: Option<NonZeroUsize>,

    /// Whether to automatically rebuild when any input files change.
    #[clap(long)]
    pub watch: bool,
}

impl BuildCommand {
    pub fn run(self, color: ColorChoice) -> anyhow::Result<()> {
        let workers = self
            .jobs
            .map(NonZeroUsize::get)
            .unwrap_or_else(|| num_cpus::get().min(8));
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(workers)
            .build()
            .context("Failed to create the build worker pool")?;
        self.run_with_pool(Arc::new(pool), color)
    }

    fn run_with_pool(self, pool: Arc<rayon::ThreadPool>, color: ColorChoice) -> anyhow::Result<()> {
        let (output_path, output_kind) = match (self.output, self.plugin) {
            (None, None) => {
                BuildCommand::command()
                    .error(
                        clap::ErrorKind::MissingRequiredArgument,
                        "one of the following arguments must be provided: \n    --output <OUTPUT>\n    --plugin <PLUGIN>",
                    )
                    .exit();
            }
            (Some(output), None) => {
                let output_kind =
                    OutputKind::from_output_path(&output).context(UNKNOWN_OUTPUT_KIND_ERR)?;

                (output, output_kind)
            }
            (None, Some(plugin)) => {
                if plugin.is_absolute() {
                    bail!("plugin flag path cannot be absolute.")
                }

                let output_kind =
                    OutputKind::from_plugin_path(&plugin).context(UNKNOWN_PLUGIN_KIND_ERR)?;
                let studio = RobloxStudio::locate()?;

                (studio.plugins_path().join(&plugin), output_kind)
            }
            _ => unreachable!(),
        };

        let project_path = resolve_path(&self.project)?;

        log::trace!("Constructing in-memory filesystem");
        let vfs = Vfs::new_default()?;
        vfs.set_watch_enabled(self.watch);

        let started = Instant::now();
        let session = if self.watch {
            ServeSession::new_with_pool(vfs, project_path, Some(pool))?
        } else {
            pool.install(|| ServeSession::new(vfs, project_path))?
        };
        log::debug!("Loaded project in {:?}", started.elapsed());
        let mut cursor = session.message_queue().cursor();

        write_model(&session, &output_path, output_kind, color)?;

        if self.watch {
            let rt = Runtime::new().context("Failed to start the async runtime for watch mode")?;

            loop {
                let receiver = session.message_queue().subscribe(cursor);
                let (new_cursor, _patch_set) = match rt.block_on(receiver) {
                    Ok(message) => message,
                    // The message queue was dropped, so there is nothing left
                    // to watch. Stop watching gracefully.
                    Err(_) => break,
                };
                cursor = new_cursor;

                write_model(&session, &output_path, output_kind, color)?;
            }
        }

        // Avoid dropping ServeSession: it's potentially VERY expensive to drop
        // and we're about to exit anyways.
        forget(session);

        Ok(())
    }
}

/// The different kinds of output that Rojo+ can build to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutputKind {
    /// An XML model file.
    Rbxmx,

    /// An XML place file.
    Rbxlx,

    /// A binary model file.
    Rbxm,

    /// A binary place file.
    Rbxl,
}

impl OutputKind {
    pub(super) fn from_output_path(output: &Path) -> Option<OutputKind> {
        let extension = output.extension()?.to_str()?;

        match extension {
            "rbxlx" => Some(OutputKind::Rbxlx),
            "rbxmx" => Some(OutputKind::Rbxmx),
            "rbxl" => Some(OutputKind::Rbxl),
            "rbxm" => Some(OutputKind::Rbxm),
            _ => None,
        }
    }

    fn from_plugin_path(output: &Path) -> Option<OutputKind> {
        let extension = output.extension()?.to_str()?;

        match extension {
            "rbxmx" => Some(OutputKind::Rbxmx),
            "rbxm" => Some(OutputKind::Rbxm),
            _ => None,
        }
    }
}

pub(super) fn xml_encode_config() -> rbx_xml::EncodeOptions<'static> {
    rbx_xml::EncodeOptions::new().property_behavior(rbx_xml::EncodePropertyBehavior::WriteUnknown)
}

#[profiling::function]
fn write_model(
    session: &ServeSession,
    output: &Path,
    output_kind: OutputKind,
    color: ColorChoice,
) -> anyhow::Result<()> {
    let started = Instant::now();
    let writer = BufferWriter::stdout(color.into());
    let project_name = session.project_name();

    let mut buffer = writer.buffer();
    write!(buffer, "Building project ")?;
    display::write_muted(&mut buffer, project_name)?;
    writeln!(buffer, "...")?;
    writer.print(&buffer)?;

    validate_document_output(&session.tree(), output_kind)?;
    log::trace!("Opening output file for write");
    let mut file = BufWriter::new(File::create(output)?);
    write_tree(&session.tree(), &mut file, output_kind)?;
    file.flush()?;
    log::debug!("Serialized project in {:?}", started.elapsed());

    let filename = output
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("<invalid utf-8>");
    let mut buffer = writer.buffer();
    write!(buffer, "Built project ")?;
    display::write_muted(&mut buffer, project_name)?;
    write!(buffer, " as ")?;
    display::write_roblox_path(&mut buffer, filename)?;
    writeln!(buffer, ".")?;
    writer.print(&buffer)?;

    Ok(())
}

fn validate_document_output(tree: &RojoTree, output_kind: OutputKind) -> anyhow::Result<()> {
    let metadata = &tree.root().metadata().native_document_metadata;
    anyhow::ensure!(
        metadata.is_none() || matches!(output_kind, OutputKind::Rbxm | OutputKind::Rbxl),
        "XML output cannot preserve native document metadata."
    );
    for instance in tree.inner().descendants() {
        if instance.referent() != tree.get_root_id() {
            anyhow::ensure!(
                tree.get_instance(instance.referent())
                    .unwrap()
                    .metadata()
                    .native_document_metadata
                    .is_none(),
                "Native document metadata cannot be merged from a nested document."
            );
        }
    }
    Ok(())
}

/// Serializes the tree in the given format. Place formats leave out the DataModel
/// itself, while model formats include the root instance and its descendants.
pub(super) fn write_tree(
    tree: &RojoTree,
    output: &mut impl Write,
    output_kind: OutputKind,
) -> anyhow::Result<()> {
    validate_document_output(tree, output_kind)?;
    let root_id = tree.get_root_id();
    if let Some(metadata) = &tree.root().metadata().native_document_metadata {
        let roots = if output_kind == OutputKind::Rbxm {
            vec![root_id]
        } else {
            tree.root().children().to_vec()
        };
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, tree.inner(), &roots)?;
        output.write_all(&crate::cli::write_document_metadata(
            &bytes,
            Some(metadata),
        )?)?;
        return Ok(());
    }

    match output_kind {
        OutputKind::Rbxm => {
            rbx_binary::to_writer(output, tree.inner(), &[root_id])?;
        }
        OutputKind::Rbxl => {
            let top_level_ids = tree.get_instance(root_id).unwrap().children();
            rbx_binary::to_writer(output, tree.inner(), top_level_ids)?;
        }
        OutputKind::Rbxmx => {
            rbx_xml::to_writer(output, tree.inner(), &[root_id], xml_encode_config())?;
        }
        OutputKind::Rbxlx => {
            let top_level_ids = tree.get_instance(root_id).unwrap().children();
            rbx_xml::to_writer(output, tree.inner(), top_level_ids, xml_encode_config())?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_document_upload_directory_reload_build_and_reexport_preserve_metadata() {
        use crate::{
            syncback::from_studio::{assemble_place, ManifestEntry, StudioService},
            NativeDocumentMetadata,
        };
        use rbx_dom_weak::{types::Variant, ustr, InstanceBuilder, WeakDom};
        let temp = tempfile::tempdir().unwrap();
        let project_path = temp.path().join("test.project.json");
        std::fs::create_dir_all(temp.path().join("src/Workspace")).unwrap();
        std::fs::write(&project_path, r#"{"name":"Test","tree":{"$className":"DataModel","Workspace":{"$className":"Workspace","$path":"src/Workspace"}},"syncbackRules":{"instancesAsDirectories":true}}"#).unwrap();
        let ordered = NativeDocumentMetadata::try_from(vec![
            ["key".into(), "first".into()],
            ["é".into(), "\0\r\n".into()],
            ["key".into(), "last".into()],
        ])
        .unwrap();
        let empty = NativeDocumentMetadata::try_from(Vec::new()).unwrap();
        let incoming = WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(
                InstanceBuilder::new("ModuleScript")
                    .with_name("Payload")
                    .with_property("Source", "return 42"),
            ),
        );
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &incoming, incoming.root().children()).unwrap();
        let bytes = crate::cli::write_document_metadata(&bytes, Some(&ordered)).unwrap();
        let place = assemble_place(
            &bytes,
            &[StudioService {
                name: "Workspace".into(),
                class_name: "Workspace".into(),
            }],
            &[ManifestEntry {
                service: "Workspace".into(),
                name: "Payload".into(),
                class_name: "ModuleScript".into(),
            }],
            None,
        )
        .unwrap();
        assert_eq!(place.metadata.as_ref(), Some(&ordered));
        let session =
            ServeSession::new_for_document(Vfs::new_default().unwrap(), &project_path).unwrap();
        let preimage = std::fs::read(&project_path).unwrap();
        let staged = crate::syncback_document(
            session.vfs(),
            &mut session.tree(),
            crate::NativeDocument {
                dom: place.dom,
                metadata: place.metadata,
            },
            session.root_project(),
            session.document_baseline(),
        )
        .unwrap();
        assert_eq!(std::fs::read(&project_path).unwrap(), preimage);
        staged.write_to_vfs(temp.path(), session.vfs()).unwrap();
        drop(session);

        for metadata in [Some(ordered), Some(empty), None] {
            let session =
                ServeSession::new_for_document(Vfs::new_default().unwrap(), &project_path).unwrap();
            let mut encoded = Vec::new();
            write_tree(&session.tree(), &mut encoded, OutputKind::Rbxl).unwrap();
            let mut document = crate::NativeDocument::from_binary(&encoded).unwrap();
            assert_eq!(
                document.metadata,
                session.root_project().native_document_metadata
            );
            let payload = document
                .dom
                .descendants()
                .find(|instance| instance.name == "Payload")
                .unwrap();
            assert_eq!(payload.class, "ModuleScript");
            assert_eq!(
                payload.properties[&ustr("Source")],
                Variant::String("return 42".into())
            );
            document.metadata = metadata.clone();
            let staged = crate::syncback_document(
                session.vfs(),
                &mut session.tree(),
                document,
                session.root_project(),
                session.document_baseline(),
            )
            .unwrap();
            staged.write_to_vfs(temp.path(), session.vfs()).unwrap();
            drop(session);
            let fresh = ServeSession::new(Vfs::new_default().unwrap(), &project_path).unwrap();
            assert_eq!(fresh.root_project().native_document_metadata, metadata);
            assert_eq!(
                fresh.tree().root().metadata().native_document_metadata,
                metadata
            );
            let mut rebuilt = Vec::new();
            write_tree(&fresh.tree(), &mut rebuilt, OutputKind::Rbxl).unwrap();
            assert_eq!(
                crate::cli::read_document_metadata(&rebuilt).unwrap(),
                metadata
            );
            let mut xml = Vec::new();
            assert_eq!(
                write_tree(&fresh.tree(), &mut xml, OutputKind::Rbxlx).is_err(),
                metadata.is_some()
            );
            if metadata.is_some() {
                assert!(xml.is_empty());
            }
        }
    }

    #[test]
    fn native_document_conflicts_do_not_write_other_files() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};
        let temp = tempfile::tempdir().unwrap();
        let project_path = temp.path().join("test.project.json");
        std::fs::create_dir_all(temp.path().join("src")).unwrap();
        std::fs::write(&project_path, r#"{"name":"Test","tree":{"$className":"Folder","$path":"src"},"syncbackRules":{"instancesAsDirectories":true}}"#).unwrap();
        std::fs::write(temp.path().join("src/Code.luau"), "return 1").unwrap();
        let session =
            ServeSession::new_for_document(Vfs::new_default().unwrap(), &project_path).unwrap();
        let document = crate::NativeDocument {
            dom: WeakDom::new(
                InstanceBuilder::new("Folder").with_name("Test").with_child(
                    InstanceBuilder::new("ModuleScript")
                        .with_name("Code")
                        .with_property("Source", "return 2"),
                ),
            ),
            metadata: Some(crate::NativeDocumentMetadata::try_from(Vec::new()).unwrap()),
        };
        let staged = crate::syncback_document(
            session.vfs(),
            &mut session.tree(),
            document,
            session.root_project(),
            session.document_baseline(),
        )
        .unwrap();
        session
            .vfs()
            .write(&project_path, b"concurrent project bytes")
            .unwrap();
        assert!(staged.write_to_vfs(temp.path(), session.vfs()).is_err());
        assert_eq!(
            std::fs::read(temp.path().join("src/Code.luau")).unwrap(),
            b"return 1"
        );
        assert_eq!(
            std::fs::read(&project_path).unwrap(),
            b"concurrent project bytes"
        );
    }

    #[test]
    fn native_document_refuses_source_drift_before_planning_and_after_confirmation() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};
        for (change, has_metadata) in [
            "edit",
            "delete",
            "new-destination",
            "new-child",
            "lfs-policy",
        ]
        .into_iter()
        .flat_map(|change| [false, true].map(move |metadata| (change, metadata)))
        {
            for after_planning in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let project_path = temp.path().join("test.project.json");
                let source = temp.path().join("src/Code.luau");
                std::fs::create_dir(temp.path().join("src")).unwrap();
                std::fs::write(&project_path, r#"{"name":"Test","tree":{"$className":"Folder","$path":"src"},"syncbackRules":{"instancesAsDirectories":true}}"#).unwrap();
                if change != "new-destination" {
                    std::fs::write(&source, "return 1").unwrap();
                }
                if change == "lfs-policy" {
                    std::fs::write(temp.path().join(".gitattributes"), "original policy").unwrap();
                }
                let vfs = Vfs::new_default().unwrap();
                vfs.set_watch_enabled(false);
                let session = ServeSession::new_for_document(vfs, &project_path).unwrap();
                let preimage = std::fs::read(&project_path).unwrap();
                let document = crate::NativeDocument {
                    dom: WeakDom::new(
                        InstanceBuilder::new("Folder").with_name("Test").with_child(
                            InstanceBuilder::new("ModuleScript")
                                .with_name("Code")
                                .with_property("Source", "return 2"),
                        ),
                    ),
                    metadata: has_metadata
                        .then(|| crate::NativeDocumentMetadata::try_from(Vec::new()).unwrap()),
                };
                let mutate = || match change {
                    "edit" | "new-destination" => std::fs::write(&source, "return 99").unwrap(),
                    "delete" => std::fs::remove_file(&source).unwrap(),
                    "new-child" => {
                        std::fs::write(temp.path().join("src/Extra.luau"), "return 99").unwrap()
                    }
                    "lfs-policy" => {
                        std::fs::write(temp.path().join(".gitattributes"), "concurrent policy")
                            .unwrap()
                    }
                    _ => unreachable!(),
                };
                if !after_planning {
                    mutate();
                }
                let staged = crate::syncback_document(
                    session.vfs(),
                    &mut session.tree(),
                    document,
                    session.root_project(),
                    session.document_baseline(),
                );
                if after_planning {
                    let staged = staged.unwrap();
                    mutate();
                    assert!(
                        staged.write_to_vfs(temp.path(), session.vfs()).is_err(),
                        "Accepted {change} after planning"
                    );
                } else {
                    assert!(staged.is_err(), "Accepted {change} before planning");
                }
                assert_eq!(std::fs::read(&project_path).unwrap(), preimage);
                match change {
                    "delete" => assert!(!source.exists()),
                    "edit" | "new-destination" => {
                        assert_eq!(std::fs::read(&source).unwrap(), b"return 99")
                    }
                    "new-child" => {
                        assert_eq!(std::fs::read(&source).unwrap(), b"return 1");
                        assert_eq!(
                            std::fs::read(temp.path().join("src/Extra.luau")).unwrap(),
                            b"return 99"
                        );
                    }
                    "lfs-policy" => {
                        assert_eq!(std::fs::read(&source).unwrap(), b"return 1");
                        assert_eq!(
                            std::fs::read(temp.path().join(".gitattributes")).unwrap(),
                            b"concurrent policy"
                        );
                    }
                    _ => unreachable!(),
                }
            }
        }
    }

    #[test]
    fn native_document_explicit_files_observe_managed_parent_membership() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("src/nested/Code.luau");
        let project = root.join("default.project.json");
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, "return 1").unwrap();
        std::fs::write(root.join("src/private.bin"), b"unread").unwrap();
        std::fs::write(&project, r#"{"name":"Test","tree":{"$className":"Folder","Code":{"$path":"src/nested/Code.luau"}}}"#).unwrap();
        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let session = ServeSession::new_for_document(vfs, &project).unwrap();
        let baseline = session.document_baseline();
        assert!(baseline
            .metadata(&root.join("src"))
            .unwrap()
            .unwrap()
            .is_dir());
        assert!(baseline
            .metadata(source.parent().unwrap())
            .unwrap()
            .unwrap()
            .is_dir());
        assert_eq!(
            baseline
                .snapshot_tree(&root.join("src/nested/Code.server.luau"))
                .unwrap(),
            None
        );
        assert!(baseline.file_bytes(&root.join("src/private.bin")).is_err());
        assert!(baseline.snapshot_tree(&root.join("src")).is_err());
        baseline.validate(session.vfs()).unwrap();
        std::fs::write(root.join("src/nested/concurrent.luau"), "return 99").unwrap();
        assert!(baseline.validate(session.vfs()).is_err());
        assert_eq!(std::fs::read(source).unwrap(), b"return 1");
    }

    #[test]
    fn native_document_unchanged_round_trip_does_not_create_transaction_state() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};
        for has_metadata in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let path = temp.path().join("test.project.json");
            let mut project = serde_json::json!({"name":"Test","tree":{"$className":"Folder"}});
            if has_metadata {
                project["nativeDocumentMetadata"] = serde_json::json!([]);
            }
            let original = serde_json::to_vec(&project).unwrap();
            std::fs::write(&path, &original).unwrap();
            let vfs = Vfs::new_default().unwrap();
            vfs.set_watch_enabled(false);
            let session = ServeSession::new_for_document(vfs, &path).unwrap();
            let staged = crate::syncback_document(
                session.vfs(),
                &mut session.tree(),
                crate::NativeDocument {
                    dom: WeakDom::new(InstanceBuilder::new("Folder").with_name("Test")),
                    metadata: session.root_project().native_document_metadata.clone(),
                },
                session.root_project(),
                session.document_baseline(),
            )
            .unwrap();
            assert!(staged.added_paths().is_empty());
            assert!(staged.removed_paths().is_empty());
            staged.write_to_vfs(temp.path(), session.vfs()).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), original);
            assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn native_document_metadata_is_not_silently_merged_or_converted() {
        let temp = tempfile::tempdir().unwrap();
        let project_path = temp.path().join("test.project.json");
        std::fs::write(
            &project_path,
            r#"{"name":"Test","nativeDocumentMetadata":[],"tree":{"$className":"Folder"}}"#,
        )
        .unwrap();
        let session = ServeSession::new(Vfs::new_default().unwrap(), &project_path).unwrap();
        let output = temp.path().join("existing.rbxmx");
        std::fs::write(&output, "existing output").unwrap();
        assert!(write_model(&session, &output, OutputKind::Rbxmx, ColorChoice::Never).is_err());
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "existing output");
        let incoming = rbx_dom_weak::WeakDom::new(rbx_dom_weak::InstanceBuilder::new("Folder"));
        assert!(crate::syncback_loop(
            session.vfs(),
            &mut session.tree(),
            incoming,
            session.root_project()
        )
        .is_err());
        std::fs::write(temp.path().join("outer.project.json"), r#"{"name":"Outer","tree":{"$className":"Folder","Child":{"$path":"test.project.json"}}}"#).unwrap();
        assert!(ServeSession::new(
            Vfs::new_default().unwrap(),
            temp.path().join("outer.project.json")
        )
        .is_err());
    }

    #[test]
    fn non_watching_build_releases_worker_pool() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("test.project.json");
        std::fs::write(
            &project,
            r#"{"name":"Test","tree":{"$className":"Folder"}}"#,
        )
        .unwrap();
        let pool = Arc::new(
            rayon::ThreadPoolBuilder::new()
                .num_threads(2)
                .build()
                .unwrap(),
        );
        let weak_pool = Arc::downgrade(&pool);
        BuildCommand {
            project,
            output: Some(temp.path().join("test.rbxm")),
            plugin: None,
            jobs: None,
            watch: false,
        }
        .run_with_pool(pool, ColorChoice::Never)
        .unwrap();
        assert!(weak_pool.upgrade().is_none());
    }
}
