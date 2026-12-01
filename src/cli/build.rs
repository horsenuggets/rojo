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

/// Serializes the tree in the given format. Place formats leave out the DataModel
/// itself, while model formats include the root instance and its descendants.
pub(super) fn write_tree(
    tree: &RojoTree,
    output: &mut impl Write,
    output_kind: OutputKind,
) -> anyhow::Result<()> {
    let root_id = tree.get_root_id();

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

    /// Insert an uncompressed leading META chunk with one entry after the binary header.
    fn with_leading_metadata(bytes: &[u8], key: &[u8], value: &[u8]) -> Vec<u8> {
        let mut payload = 1_u32.to_le_bytes().to_vec();
        for text in [key, value] {
            payload.extend_from_slice(&(text.len() as u32).to_le_bytes());
            payload.extend_from_slice(text);
        }
        let mut output = bytes[..32].to_vec();
        output.extend_from_slice(b"META");
        output.extend_from_slice(&0_u32.to_le_bytes());
        output.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        output.extend_from_slice(&0_u32.to_le_bytes());
        output.extend_from_slice(&payload);
        output.extend_from_slice(&bytes[32..]);
        output
    }

    #[test]
    fn native_document_upload_skips_generated_metadata_without_storing_it() {
        use crate::syncback::from_studio::{assemble_place, ManifestEntry, StudioService};
        use rbx_dom_weak::{types::Variant, ustr, InstanceBuilder, WeakDom};
        for (key, accepted) in [
            (b"ExplicitAutoJoints".as_slice(), true),
            (b"OtherKey".as_slice(), false),
        ] {
            let temp = tempfile::tempdir().unwrap();
            let project_path = temp.path().join("test.project.json");
            std::fs::create_dir_all(temp.path().join("src/Workspace")).unwrap();
            std::fs::write(&project_path, r#"{"name":"Test","tree":{"$className":"DataModel","Workspace":{"$className":"Workspace","$path":"src/Workspace"}},"syncbackRules":{"instancesAsDirectories":true}}"#).unwrap();
            let preimage = std::fs::read(&project_path).unwrap();
            let incoming = WeakDom::new(
                InstanceBuilder::new("DataModel").with_child(
                    InstanceBuilder::new("ModuleScript")
                        .with_name("Payload")
                        .with_property("Source", "return 42"),
                ),
            );
            let mut bytes = Vec::new();
            rbx_binary::to_writer(&mut bytes, &incoming, incoming.root().children()).unwrap();
            let bytes = with_leading_metadata(&bytes, key, b"secret value");
            let place = assemble_place(
                &bytes,
                &[StudioService {
                    name: "Workspace".into(),
                    class_name: "Workspace".into(),
                    excluded_children: Vec::new(),
                }],
                &[ManifestEntry {
                    service: "Workspace".into(),
                    name: "Payload".into(),
                    class_name: "ModuleScript".into(),
                }],
                None,
            );
            if !accepted {
                let error = format!("{:#}", place.unwrap_err());
                assert!(error.contains("native chunk \"META\""), "{error}");
                assert!(!error.contains("secret value"));
                continue;
            }
            let place = place.unwrap();
            let session =
                ServeSession::new_for_document(Vfs::new_default().unwrap(), &project_path).unwrap();
            let staged = crate::syncback::syncback_document(
                session.vfs(),
                &mut session.tree(),
                place.dom,
                session.root_project(),
                session.document_baseline(),
            )
            .unwrap();
            staged.write_to_vfs(temp.path(), session.vfs()).unwrap();
            drop(session);

            // Generated metadata is internal, so it never lands in project or meta files.
            assert_eq!(std::fs::read(&project_path).unwrap(), preimage);
            for entry in walkdir::WalkDir::new(temp.path()) {
                let entry = entry.unwrap();
                if entry.file_type().is_file() {
                    let contents = std::fs::read(entry.path()).unwrap();
                    assert!(!contents
                        .windows(b"ExplicitAutoJoints".len())
                        .any(|window| window == b"ExplicitAutoJoints"));
                }
            }
            let fresh = ServeSession::new(Vfs::new_default().unwrap(), &project_path).unwrap();
            let mut rebuilt = Vec::new();
            write_tree(&fresh.tree(), &mut rebuilt, OutputKind::Rbxl).unwrap();
            crate::cli::ensure_upload_safe(&rebuilt).unwrap();
            let dom = rbx_binary::from_reader(rebuilt.as_slice()).unwrap();
            let payload = dom
                .descendants()
                .find(|instance| instance.name == "Payload")
                .unwrap();
            assert_eq!(payload.class, "ModuleScript");
            assert_eq!(
                payload.properties[&ustr("Source")],
                Variant::String("return 42".into())
            );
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
        let dom = WeakDom::new(
            InstanceBuilder::new("Folder").with_name("Test").with_child(
                InstanceBuilder::new("ModuleScript")
                    .with_name("Code")
                    .with_property("Source", "return 2"),
            ),
        );
        let staged = crate::syncback::syncback_document(
            session.vfs(),
            &mut session.tree(),
            dom,
            session.root_project(),
            session.document_baseline(),
        )
        .unwrap();
        session
            .vfs()
            .write(&project_path, b"concurrent project bytes")
            .unwrap();
        let error = staged
            .write_to_vfs(temp.path(), session.vfs())
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("Project file changed before persistence at "),
            "{error}"
        );
        assert!(!error.contains("Package source"));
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
        for change in [
            "edit",
            "delete",
            "new-destination",
            "new-child",
            "lfs-policy",
        ] {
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
                let dom = WeakDom::new(
                    InstanceBuilder::new("Folder").with_name("Test").with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name("Code")
                            .with_property("Source", "return 2"),
                    ),
                );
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
                let staged = crate::syncback::syncback_document(
                    session.vfs(),
                    &mut session.tree(),
                    dom,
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
        // Observations key the exact backend namespace, which spells canonical Windows
        // paths without the `\\?\` prefix that `std::fs::canonicalize` adds.
        let root = dunce::canonicalize(temp.path()).unwrap();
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
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("test.project.json");
        let original = br#"{"name":"Test","tree":{"$className":"Folder"}}"#;
        std::fs::write(&path, original).unwrap();
        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let session = ServeSession::new_for_document(vfs, &path).unwrap();
        let staged = crate::syncback::syncback_document(
            session.vfs(),
            &mut session.tree(),
            WeakDom::new(InstanceBuilder::new("Folder").with_name("Test")),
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

    #[test]
    fn native_document_refuses_out_of_root_mounts_before_the_prompt() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};
        for mount in ["../shared", "src/../../shared"] {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().join("project");
            let shared = temp.path().join("shared/Code.luau");
            std::fs::create_dir_all(root.join("src")).unwrap();
            std::fs::create_dir_all(shared.parent().unwrap()).unwrap();
            std::fs::write(&shared, "return 1").unwrap();
            let project_path = root.join("default.project.json");
            let project = serde_json::json!({
                "name": "Test",
                "tree": {"$className": "Folder", "Shared": {"$path": mount}},
            });
            let project_bytes = serde_json::to_vec(&project).unwrap();
            std::fs::write(&project_path, &project_bytes).unwrap();
            let vfs = Vfs::new_default().unwrap();
            vfs.set_watch_enabled(false);
            let session = ServeSession::new_for_document(vfs, &project_path).unwrap();
            let dom = WeakDom::new(
                InstanceBuilder::new("Folder").with_name("Test").with_child(
                    InstanceBuilder::new("Folder")
                        .with_name("Shared")
                        .with_child(
                            InstanceBuilder::new("ModuleScript")
                                .with_name("Code")
                                .with_property("Source", "return 1"),
                        )
                        .with_child(
                            InstanceBuilder::new("ModuleScript")
                                .with_name("Added")
                                .with_property("Source", "return 2"),
                        ),
                ),
            );
            // The CLI prompts only after this returns a plan, so refusing here means the
            // user is never asked to confirm a write that cannot happen.
            let error = crate::syncback::syncback_document(
                session.vfs(),
                &mut session.tree(),
                dom,
                session.root_project(),
                session.document_baseline(),
            )
            .err()
            .unwrap_or_else(|| panic!("Planned an out-of-root write through {mount}"))
            .to_string();
            assert!(
                error.contains("because it is outside the project folder"),
                "{error}"
            );
            assert_eq!(std::fs::read(&shared).unwrap(), b"return 1");
            assert!(!shared.with_file_name("Added.luau").exists());
            assert_eq!(std::fs::read(&project_path).unwrap(), project_bytes);
            assert!(!root.join(".rojo").exists());
        }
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
