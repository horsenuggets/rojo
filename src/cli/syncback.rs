use std::{
    io::{self, BufReader, Write as _},
    mem::forget,
    net::IpAddr,
    path::{Path, PathBuf},
    time::Instant,
};

use anyhow::Context;
use clap::Parser;
use fs_err::File;
use memofs::Vfs;
use rbx_dom_weak::WeakDom;
use termcolor::{BufferWriter, Color, ColorChoice, ColorSpec, WriteColor};

use crate::{
    path_serializer::display_absolute,
    serve_session::ServeSession,
    syncback::{
        from_studio::{inherit_service_properties, studio_services, ExcludedStudioChild},
        plan::SyncbackPlan,
        syncback_document, syncback_studio_document, FsSnapshot,
    },
    web::studio_syncback,
};

use super::{resolve_path, serve::resolve_bind_address, GlobalOptions};

mod plan_output;
use plan_output::PlanOutput;

const UNKNOWN_INPUT_KIND_ERR: &str = "Could not detect what kind of file was inputted. \
                                       Expected input file to end in .rbxl, .rbxlx, .rbxm, or .rbxmx.";

/// Performs 'syncback' for the provided project, using the `input` file
/// given.
///
/// Syncback exists to convert Roblox files into a Rojo+ project automatically.
/// It uses the project.json file provided to traverse the Roblox file passed as
/// to serialize Instances to the file system in a format that Rojo+ understands.
///
/// To ease programmatic use, this command pipes all normal output to stderr.
#[derive(Debug, Parser)]
pub struct SyncbackCommand {
    /// Path to the project to sync back to.
    #[clap(default_value = "")]
    pub project: PathBuf,

    /// Path to the Roblox file to pull Instances from.
    #[clap(long, short, required_unless_present = "from-studio")]
    pub input: Option<PathBuf>,

    /// If provided, Instances are pulled from the place open in Studio instead
    /// of a file. Rojo+ waits for the Studio plugin to upload the place.
    #[clap(long, conflicts_with = "input")]
    pub from_studio: bool,

    /// Exclude every exact matching direct child before Studio capture. Repeat for
    /// multiple SERVICE/CHILD pairs. Shared parent representations may be refused.
    #[clap(
        long,
        value_name = "SERVICE/CHILD",
        requires = "from-studio",
        conflicts_with = "input"
    )]
    pub exclude_studio_child: Vec<ExcludedStudioChild>,

    /// The IP address to wait for Studio on, with `--from-studio`. Defaults to
    /// `127.0.0.1`.
    #[clap(long, requires = "from-studio", conflicts_with = "input")]
    pub address: Option<IpAddr>,

    /// The port to wait for Studio on, with `--from-studio`. Defaults to the
    /// project's preference, or the first free port from `34872`.
    #[clap(long, requires = "from-studio", conflicts_with = "input")]
    pub port: Option<u16>,

    /// If provided, a list all of the files and directories that will be
    /// added or removed is emitted into stdout.
    #[clap(long, short)]
    pub list: bool,

    /// If provided, syncback will not actually write anything to the file
    /// system. The command will otherwise run normally.
    #[clap(long)]
    pub dry_run: bool,

    /// If provided, runs the same planning and refusal checks as a real syncback,
    /// writes a JSON plan of the paths it would add, remove and replace to FILE, and
    /// changes nothing else. FILE must be outside the project. Checks taken under the
    /// transaction lock can still refuse a later real syncback, and the plan is stale
    /// once the filesystem changes. Pending recovery state in `.rojo` is refused
    /// instead of recovered.
    #[clap(long, value_name = "FILE", conflicts_with = "dry-run")]
    pub plan: Option<PathBuf>,

    /// If provided, the prompt for writing to the file system is skipped.
    #[clap(long, short = 'y')]
    pub non_interactive: bool,
}

impl SyncbackCommand {
    pub fn run(&self, global: GlobalOptions) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.exclude_studio_child.is_empty() || (self.from_studio && self.input.is_none()),
            "Studio child exclusions require --from-studio"
        );
        let path_old = resolve_path(&self.project)?;

        let vfs = Vfs::new_default()?;
        vfs.set_watch_enabled(false);

        let project_start_timer = Instant::now();
        let session_old = if self.plan.is_some() {
            ServeSession::new_for_document_plan(vfs, path_old.clone())?
        } else {
            ServeSession::new_for_document(vfs, path_old.clone())?
        };
        log::debug!(
            "Finished opening project in {:0.02}s",
            project_start_timer.elapsed().as_secs_f32()
        );
        let input_path = self.input.as_deref().map(resolve_path).transpose()?;
        // Resolve the local input before decoding, and retain this identity rather than
        // rebuilding protection from files planning might later generate or reread.
        let input_identity = if self.plan.is_some() {
            input_path
                .as_deref()
                .map(fs_err::canonicalize)
                .transpose()?
        } else {
            None
        };
        // Refuse before decoding or waiting on Studio, which can take a while.
        let plan_output = self
            .plan
            .as_deref()
            .map(|path| PlanOutput::acquire(path, session_old.root_project().folder_location()))
            .transpose()?;
        if let Some(output) = &plan_output {
            output.validate_inputs(
                input_path.as_deref().zip(input_identity.as_deref()),
                session_old.document_baseline(),
            )?;
        }

        let dom_start_timer = Instant::now();
        let dom_new = match input_path.as_deref() {
            Some(path_new) => {
                let input_kind = FileKind::from_path(path_new).context(UNKNOWN_INPUT_KIND_ERR)?;
                read_dom(path_new, input_kind)?
            }
            None => self.receive_from_studio(&session_old, global.color.into())?,
        };
        log::debug!(
            "Finished reading the place in {:0.02}s",
            dom_start_timer.elapsed().as_secs_f32()
        );

        let mut dom_old = session_old.tree();

        log::debug!("Old root: {}", dom_old.inner().root().class);
        log::debug!("New root: {}", dom_new.root().class);

        if log::log_enabled!(log::Level::Trace) {
            log::trace!("Children of old root:");
            for child in dom_old.inner().root().children() {
                let inst = dom_old.get_instance(*child).unwrap();
                log::trace!("{} (class: {})", inst.name(), inst.class_name());
            }
            log::trace!("Children of new root:");
            for child in dom_new.root().children() {
                let inst = dom_new.get_by_ref(*child).unwrap();
                log::trace!("{} (class: {})", inst.name, inst.class);
            }
        }

        let syncback_timer = Instant::now();
        eprintln!("Beginning syncback...");
        let snapshot = if self.exclude_studio_child.is_empty() {
            syncback_document(
                session_old.vfs(),
                &mut dom_old,
                dom_new,
                session_old.root_project(),
                session_old.document_baseline(),
            )
        } else {
            syncback_studio_document(
                session_old.vfs(),
                &mut dom_old,
                dom_new,
                session_old.root_project(),
                session_old.document_baseline(),
                &self.exclude_studio_child,
            )
        }?;
        log::debug!(
            "Syncback finished in {:.02}s!",
            syncback_timer.elapsed().as_secs_f32()
        );

        let base_path = session_old.root_project().folder_location();
        if self.list {
            list_files(&snapshot, global.color.into(), base_path)?;
        }

        if let Some(output) = &plan_output {
            let preview = snapshot.preview_document_write(base_path, session_old.vfs())?;
            let plan = SyncbackPlan::new(&preview)?.to_json()?;
            output.validate_inputs(
                input_path.as_deref().zip(input_identity.as_deref()),
                session_old.document_baseline(),
            )?;
            output.write(&plan)?;
            eprintln!(
                "Wrote the syncback plan to \"{}\" without changing the project.",
                output.path().display()
            );
        } else if !self.dry_run {
            if !self.non_interactive {
                eprintln!(
                    "Would write {} files/folders and remove {} files/folders.",
                    snapshot.added_paths().len(),
                    snapshot.removed_paths().len()
                );
                eprint!("Is this okay? (Y/N): ");
                io::stderr().flush()?;
                let mut line = String::with_capacity(1);
                io::stdin().read_line(&mut line)?;
                line = line.trim().to_lowercase();
                if line != "y" {
                    eprintln!("Aborting due to user input!");
                    return Ok(());
                }
            }
            eprintln!("Writing to the file system...");
            snapshot.write_to_vfs(base_path, session_old.vfs())?;
            eprintln!("Finished syncback.")
        } else {
            eprintln!(
                "Would write {} files/folders and remove {} files/folders.",
                snapshot.added_paths().len(),
                snapshot.removed_paths().len()
            );
            eprintln!("Aborting before writing to file system due to `--dry-run`");
        }

        // It is potentially prohibitively expensive to drop a ServeSession,
        // and the program is about to exit anyway so we're just going to forget
        // about it.
        drop(dom_old);
        forget(session_old);

        Ok(())
    }

    /// Waits for the Studio plugin to upload the open place, then rebuilds it.
    fn receive_from_studio(
        &self,
        session: &ServeSession,
        color: ColorChoice,
    ) -> anyhow::Result<WeakDom> {
        let mut services = studio_services(session.tree().inner())?;
        for exclusion in &self.exclude_studio_child {
            exclusion.apply(&mut services)?;
        }
        let (ip, port) = resolve_bind_address(session, self.address, self.port)?;

        let place = studio_syncback::receive_place(
            (ip, port).into(),
            session.serve_allowed_hosts(),
            session.project_name().to_owned(),
            services,
            |address| {
                let _ = show_waiting_message(address.ip(), address.port(), color);
            },
        )?;

        let mut dom = place.dom;
        let instance_count = dom.descendants().count() - 1;
        eprintln!(
            "Received {} from Studio.",
            plural(instance_count, "instance", "instances")
        );
        if !place.dropped.is_empty() {
            eprintln!(
                "Studio couldn't serialize {}, so {} skipped.",
                plural(place.dropped.len(), "instance", "instances"),
                if place.dropped.len() == 1 {
                    "it was"
                } else {
                    "they were"
                }
            );
            for entry in &place.dropped {
                eprintln!("  {}.{} ({})", entry.service, entry.name, entry.class_name);
            }
        }

        inherit_service_properties(&mut dom, session.tree().inner());
        Ok(dom)
    }
}

fn plural(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

fn show_waiting_message(ip: IpAddr, port: u16, color: ColorChoice) -> io::Result<()> {
    let mut green = ColorSpec::new();
    green.set_fg(Some(Color::Green)).set_bold(true);

    let writer = BufferWriter::stderr(color);
    let mut buffer = writer.buffer();

    let address = if ip.is_loopback() {
        "localhost".to_owned()
    } else {
        ip.to_string()
    };

    write!(&mut buffer, "Waiting for Studio on ")?;
    buffer.set_color(&green)?;
    write!(&mut buffer, "{address}:{port}")?;
    buffer.reset()?;
    writeln!(&mut buffer, ".")?;
    writeln!(
        &mut buffer,
        "Run \"shared.RojoPlus.syncbackFromStudio(\"{address}\", {port})\" in Studio to send the \
         open place."
    )?;

    writer.print(&buffer)
}

fn read_dom(path: &Path, file_kind: FileKind) -> anyhow::Result<WeakDom> {
    let content = BufReader::new(File::open(path)?);
    match file_kind {
        FileKind::Rbxl => rbx_binary::from_reader(content).with_context(|| {
            format!(
                "Could not deserialize binary place file at {}",
                path.display()
            )
        }),
        FileKind::Rbxlx => rbx_xml::from_reader(content, xml_decode_config())
            .with_context(|| format!("Could not deserialize XML place file at {}", path.display())),
        FileKind::Rbxm => {
            let temp_tree = rbx_binary::from_reader(content).with_context(|| {
                format!(
                    "Could not deserialize binary place file at {}",
                    path.display()
                )
            })?;

            process_model_dom(temp_tree)
        }
        FileKind::Rbxmx => {
            let temp_tree =
                rbx_xml::from_reader(content, xml_decode_config()).with_context(|| {
                    format!("Could not deserialize XML model file at {}", path.display())
                })?;
            process_model_dom(temp_tree)
        }
    }
}

fn process_model_dom(mut dom: WeakDom) -> anyhow::Result<WeakDom> {
    let temp_children = dom.root().children();
    if temp_children.len() == 1 {
        let real_root = temp_children[0];
        // Promote the existing root without cloning: root-to-child and child-to-root
        // references must keep the same referents as the rest of the captured graph.
        dom.transfer_within(real_root, rbx_dom_weak::types::Ref::none());
        let (container, mut instances) = dom.into_raw();
        instances.remove(&container);
        // XML properties are assigned after insertion and can bypass the DOM's UniqueId
        // invariant. Reject them rather than panic or regenerate captured identities.
        let mut unique_ids = std::collections::HashSet::new();
        for instance in instances.values() {
            match instance.properties.get(&rbx_dom_weak::ustr("UniqueId")) {
                Some(rbx_dom_weak::types::Variant::UniqueId(id)) => {
                    anyhow::ensure!(
                        unique_ids.insert(*id),
                        "Cannot preserve model with duplicate UniqueId {id}"
                    );
                }
                None => {}
                Some(value) => anyhow::bail!(
                    "Cannot preserve model with UniqueId of type {:?}",
                    value.ty()
                ),
            }
        }
        Ok(WeakDom::from_raw(real_root, instances))
    } else {
        anyhow::bail!(
            "Rojo+ does not currently support models with more \
        than one Instance at the Root!"
        );
    }
}

#[test]
fn studio_child_exclusion_requires_capture_and_accepts_repetition() {
    assert!(SyncbackCommand::try_parse_from([
        "syncback",
        "--input",
        "place.rbxl",
        "--exclude-studio-child",
        "ServerStorage/LocalConfig"
    ])
    .is_err());
    assert!(SyncbackCommand::try_parse_from([
        "syncback",
        "--from-studio",
        "--exclude-studio-child",
        "ServerStorage/LocalConfig/Child"
    ])
    .is_err());
    let command = SyncbackCommand::try_parse_from([
        "syncback",
        "--from-studio",
        "--exclude-studio-child",
        "ServerStorage/LocalConfig",
        "--exclude-studio-child",
        "Workspace/Private",
    ])
    .unwrap();
    assert_eq!(command.exclude_studio_child.len(), 2);
}

#[test]
fn plan_conflicts_with_dry_run_but_accepts_non_interactive() {
    let parse = |extra: &[&str]| {
        SyncbackCommand::try_parse_from(
            ["syncback", "--input", "place.rbxl", "--plan", "plan.json"]
                .iter()
                .chain(extra),
        )
    };
    assert!(parse(&["--dry-run"]).is_err());
    let command = parse(&["--non-interactive"]).unwrap();
    assert_eq!(command.plan.as_deref(), Some(Path::new("plan.json")));
    assert!(command.non_interactive && !command.dry_run);
    assert!(
        SyncbackCommand::try_parse_from(["syncback", "--input", "place.rbxl", "--dry-run"])
            .unwrap()
            .plan
            .is_none()
    );
}

#[test]
fn plan_output_paths_inside_the_project_are_refused() {
    let directory = tempfile::tempdir().unwrap();
    let base = fs_err::canonicalize(directory.path()).unwrap();
    let root = base.join("project");
    fs_err::create_dir_all(root.join("src")).unwrap();
    fs_err::write(root.join("existing.json"), "").unwrap();
    fs_err::create_dir_all(base.join("outside")).unwrap();
    for inside in [
        root.join("plan.json"),
        root.join("existing.json"),
        root.join("src/plan.json"),
        base.join("outside/../project/plan.json"),
    ] {
        let error = PlanOutput::acquire(&inside, &root)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("inside the project folder"), "{error}");
    }
    assert!(PlanOutput::acquire(&base, &root).is_err());
    assert_eq!(
        PlanOutput::acquire(&base.join("plan.json"), &root)
            .unwrap()
            .path(),
        base.join("plan.json")
    );
    assert!(PlanOutput::acquire(&base.join("missing/plan.json"), &root).is_err());
    #[cfg(unix)]
    {
        let link = base.join("link");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        assert!(PlanOutput::acquire(&link.join("plan.json"), &root).is_err());
        let dangling = base.join("dangling.json");
        std::os::unix::fs::symlink(root.join("absent.json"), &dangling).unwrap();
        let error = PlanOutput::acquire(&dangling, &root)
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains("dangling symbolic link"), "{error}");
    }
    // Refusals never create the plan file.
    assert!(!root.join("plan.json").exists());
}

#[test]
fn model_root_promotion_preserves_graph_referents_and_values() {
    use rbx_dom_weak::{
        types::{Ref, Variant},
        ustr, InstanceBuilder,
    };

    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let container = dom.root_ref();
    let root = dom.insert(
        container,
        InstanceBuilder::new("ObjectValue").with_name("ModelRoot"),
    );
    let first = dom.insert(root, InstanceBuilder::new("ObjectValue").with_name("Twin"));
    let second = dom.insert(root, InstanceBuilder::new("ObjectValue").with_name("Twin"));
    for (owner, target) in [(root, first), (first, root), (second, second)] {
        dom.get_by_ref_mut(owner)
            .unwrap()
            .properties
            .insert(ustr("Value"), Variant::Ref(target));
    }
    let promoted = process_model_dom(dom).unwrap();
    assert_eq!(promoted.root_ref(), root);
    assert_eq!(promoted.root().parent(), Ref::none());
    assert_eq!(promoted.root().name, "ModelRoot");
    assert_eq!(promoted.root().children(), &[first, second]);
    assert!(promoted.get_by_ref(container).is_none());
    for (owner, target) in [(root, first), (first, root), (second, second)] {
        assert_eq!(
            promoted
                .get_by_ref(owner)
                .unwrap()
                .properties
                .get(&ustr("Value")),
            Some(&Variant::Ref(target))
        );
    }
}

#[test]
fn model_root_promotion_rejects_duplicate_xml_unique_ids_without_panicking() {
    let xml = br#"<roblox version="4">
        <Item class="Folder" referent="root">
            <Properties>
                <string name="Name">Root</string>
                <UniqueId name="UniqueId">44b188dace632b4702e9c68d004815fc</UniqueId>
            </Properties>
            <Item class="Folder" referent="child">
                <Properties>
                    <string name="Name">Child</string>
                    <UniqueId name="UniqueId">44b188dace632b4702e9c68d004815fc</UniqueId>
                </Properties>
            </Item>
        </Item>
    </roblox>"#;
    let dom = rbx_xml::from_reader(&xml[..], xml_decode_config()).unwrap();
    let root = dom.root().children()[0];
    let child = dom.get_by_ref(root).unwrap().children()[0];
    assert_eq!(dom.get_unique_id(root), dom.get_unique_id(child));
    assert!(process_model_dom(dom)
        .unwrap_err()
        .to_string()
        .contains("duplicate UniqueId"));
}

#[test]
fn model_root_promotion_rejects_wrong_typed_xml_unique_id_without_panicking() {
    let xml = br#"<roblox version="4">
        <Item class="NotARealClass" referent="root">
            <Properties><string name="UniqueId">invalid</string></Properties>
        </Item>
    </roblox>"#;
    let dom = rbx_xml::from_reader(&xml[..], xml_decode_config()).unwrap();
    assert!(process_model_dom(dom)
        .unwrap_err()
        .to_string()
        .contains("UniqueId of type String"));
}

fn xml_decode_config() -> rbx_xml::DecodeOptions<'static> {
    rbx_xml::DecodeOptions::new().property_behavior(rbx_xml::DecodePropertyBehavior::ReadUnknown)
}

/// The different kinds of input that Rojo+ can syncback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileKind {
    /// An XML model file.
    Rbxmx,

    /// An XML place file.
    Rbxlx,

    /// A binary model file.
    Rbxm,

    /// A binary place file.
    Rbxl,
}

impl FileKind {
    fn from_path(output: &Path) -> Option<FileKind> {
        let extension = output.extension()?.to_str()?;

        match extension {
            "rbxlx" => Some(FileKind::Rbxlx),
            "rbxmx" => Some(FileKind::Rbxmx),
            "rbxl" => Some(FileKind::Rbxl),
            "rbxm" => Some(FileKind::Rbxm),
            _ => None,
        }
    }
}

fn list_files(snapshot: &FsSnapshot, color: ColorChoice, base_path: &Path) -> io::Result<()> {
    let no_color = ColorSpec::new();
    let mut add_color = ColorSpec::new();
    add_color.set_fg(Some(Color::Green));
    let mut remove_color = ColorSpec::new();
    remove_color.set_fg(Some(Color::Red));

    let writer = BufferWriter::stdout(color);
    let mut buffer = writer.buffer();

    let added = snapshot.added_paths();
    if !added.is_empty() {
        buffer.set_color(&add_color)?;
        for path in added {
            writeln!(
                &mut buffer,
                "Writing {}",
                display_absolute(path.strip_prefix(base_path).unwrap_or(path))
            )?;
        }
    }
    let removed = snapshot.removed_paths();
    if !removed.is_empty() {
        buffer.set_color(&remove_color)?;
        for path in removed {
            writeln!(
                &mut buffer,
                "Removing {}",
                display_absolute(path.strip_prefix(base_path).unwrap_or(path))
            )?;
        }
    }
    buffer.set_color(&no_color)?;

    writer.print(&buffer)
}
