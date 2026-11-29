use std::{
    collections::BTreeMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use rbx_dom_weak::{InstanceBuilder, WeakDom};
use serde_json::{json, Value};
use tempfile::tempdir;

use crate::rojo_test::{
    io_util::{copy_recursive, ROJO_PATH, SYNCBACK_TESTS_PATH},
    syncback_util::fixture_tree,
};

type Tree = BTreeMap<PathBuf, Option<Vec<u8>>>;

/// Fixtures that refuse are covered by `run_syncback_refusal_test` in both modes.
const REFUSING_FIXTURES: [&str; 1] = ["rbxm_fallback"];

const PAYLOAD_SENTINEL: &str = "PAYLOAD-SENTINEL-7f3a";

fn syncback(project: &Path, input: &Path, extra: &[&OsStr]) -> Output {
    Command::new(ROJO_PATH)
        .args(["--color", "never", "syncback"])
        .arg(project)
        .arg("--input")
        .arg(input)
        .arg("--non-interactive")
        .args(extra)
        .output()
        .expect("Couldn't spawn syncback process")
}

fn plan(project: &Path, input: &Path, file: &Path) -> Output {
    syncback(project, input, &[OsStr::new("--plan"), file.as_os_str()])
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).replace('\\', "/")
}

fn without(tree: &Tree, root: &Path, files: &[&Path]) -> Tree {
    let mut tree = tree.clone();
    for file in files {
        tree.remove(file.strip_prefix(root).unwrap());
    }
    tree
}

/// The paths a real write changed, in the plan's shape and order. Private recovery
/// state is left out, since a real write may keep its lock files there.
fn observed_changes(before: &Tree, after: &Tree) -> Value {
    let visible = |path: &&PathBuf| !path.as_os_str().is_empty() && !path.starts_with(".rojo");
    let name = |path: &PathBuf| path.to_str().unwrap().replace('\\', "/");
    let sorted = |mut paths: Vec<String>| {
        paths.sort();
        json!(paths)
    };
    let mut added_files: Vec<_> = after
        .iter()
        .filter(|(path, contents)| {
            visible(path) && contents.is_some() && before.get(*path) != Some(*contents)
        })
        .map(|(path, contents)| (name(path), contents.as_ref().unwrap().len()))
        .collect();
    added_files.sort();
    let dirs = |tree: &Tree, other: &Tree| {
        tree.iter()
            .filter(|(path, contents)| {
                visible(path) && contents.is_none() && other.get(*path) != Some(&None)
            })
            .map(|(path, _)| name(path))
            .collect()
    };
    let removed_files = before
        .iter()
        .filter(|(path, contents)| {
            visible(path) && contents.is_some() && !matches!(after.get(*path), Some(Some(_)))
        })
        .map(|(path, _)| name(path))
        .collect();
    json!({
        "addedFiles": added_files
            .into_iter()
            .map(|(path, bytes)| json!({"path": path, "bytes": bytes}))
            .collect::<Vec<_>>(),
        "addedDirs": sorted(dirs(after, before)),
        "removedFiles": sorted(removed_files),
        "removedDirs": sorted(dirs(before, after)),
    })
}

fn planned_changes(plan: &Value) -> Value {
    json!({
        "addedFiles": plan["addedFiles"],
        "addedDirs": plan["addedDirs"],
        "removedFiles": plan["removedFiles"],
        "removedDirs": plan["removedDirs"],
    })
}

/// A planned run must write nothing but its plan file, anywhere in the temporary
/// directory, including private `.rojo` state, and repeat byte for byte. The plan must
/// then list exactly the paths that a real write changes.
#[test]
fn plans_write_only_their_file_repeat_exactly_and_match_the_real_write() {
    let mut fixtures: Vec<_> = fs_err::read_dir(SYNCBACK_TESTS_PATH)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| !REFUSING_FIXTURES.contains(&name.as_str()))
        .collect();
    fixtures.sort();
    assert!(fixtures.iter().any(|name| name == "respect_old_middleware"));
    assert!(fixtures.len() > 20);
    let mut changed_fixtures = 0;
    for name in fixtures {
        let fixture = Path::new(SYNCBACK_TESTS_PATH).join(&name);
        let mut input = fixture.join("input.rbxl");
        if !input.exists() {
            input.set_file_name("input.rbxm");
        }
        let dir = tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let project = base.join(&name);
        fs_err::create_dir(&project).unwrap();
        copy_recursive(&fixture.join("input-project"), &project).unwrap();

        let before = fixture_tree(&base);
        let (first, second) = (base.join("first.json"), base.join("second.json"));
        assert_success(&plan(&project, &input, &first));
        assert_success(&plan(&project, &input, &second));
        assert_eq!(
            without(&fixture_tree(&base), &base, &[&first, &second]),
            before,
            "{name}"
        );
        let bytes = fs_err::read(&first).unwrap();
        assert_eq!(bytes, fs_err::read(&second).unwrap(), "{name}");
        assert!(bytes.ends_with(b"}\n"), "{name}");
        let plan: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(plan["version"], 1, "{name}");

        let project_before = fixture_tree(&project);
        assert_success(&syncback(&project, &input, &[]));
        let observed = observed_changes(&project_before, &fixture_tree(&project));
        assert_eq!(planned_changes(&plan), observed, "{name}");
        let roots = plan["replacementRoots"].as_array().unwrap();
        let changed = observed
            .as_object()
            .unwrap()
            .values()
            .any(|paths| !paths.as_array().unwrap().is_empty());
        assert_eq!(
            roots.iter().any(|root| root["changed"] == true),
            changed,
            "{name}"
        );
        assert!(roots.iter().any(|root| root["path"] == plan["projectFile"]));
        changed_fixtures += usize::from(changed);
    }
    // The parity check must cover real additions and removals, not only no-ops.
    assert!(changed_fixtures > 10);
}

/// Insert an uncompressed leading META chunk with one entry, as Studio saves it.
fn with_leading_metadata(bytes: &[u8], key: &str, value: &str) -> Vec<u8> {
    let mut payload = 1_u32.to_le_bytes().to_vec();
    for text in [key, value] {
        payload.extend_from_slice(&(text.len() as u32).to_le_bytes());
        payload.extend_from_slice(text.as_bytes());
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

/// A small project whose place adds a script and removes another, each holding a
/// sentinel that must never reach the plan.
fn sentinel_project(base: &Path) -> (PathBuf, PathBuf) {
    let project = base.join("project");
    fs_err::create_dir_all(project.join("src")).unwrap();
    fs_err::write(
        project.join("default.project.json"),
        r#"{"name":"Plan","tree":{"$className":"DataModel","ReplicatedStorage":{"$path":"src"}}}"#,
    )
    .unwrap();
    fs_err::write(
        project.join("src/Old.luau"),
        format!("return '{PAYLOAD_SENTINEL}'"),
    )
    .unwrap();

    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let storage = dom.insert(dom.root_ref(), InstanceBuilder::new("ReplicatedStorage"));
    dom.insert(
        storage,
        InstanceBuilder::new("ModuleScript")
            .with_name("Module")
            .with_property("Source", format!("return '{PAYLOAD_SENTINEL}'")),
    );
    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, &[storage]).unwrap();
    let input = base.join("input.rbxl");
    fs_err::write(&input, bytes).unwrap();
    (project, input)
}

fn assert_protected_plan_refusal(base: &Path, project: &Path, input: &Path, file: &Path) {
    let before = fixture_tree(base);
    let output = plan(project, input, file);
    let after = fixture_tree(base);
    // Report the original destructive success and complete byte/kind comparison together.
    assert!(
        !output.status.success() && after == before,
        "Expected a write-free protected-entry refusal. Success = {}, fixture unchanged = {}. {}",
        output.status.success(),
        after == before,
        stderr(&output)
    );
    assert!(
        stderr(&output).contains("protected input entry"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn plans_refuse_the_local_input_entry_and_path_aliases() {
    for alias in ["input.rbxl", "elsewhere/../input.rbxl", "./input.rbxl"] {
        let dir = tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (project, input) = sentinel_project(&base);
        fs_err::create_dir(base.join("elsewhere")).unwrap();
        assert_protected_plan_refusal(&base, &project, &input, &base.join(alias));
        assert_protected_plan_refusal(&base, &project, &base.join(alias), &input);
    }
}

#[test]
fn plans_refuse_the_input_before_decoding_it() {
    let dir = tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (project, input) = sentinel_project(&base);
    fs_err::write(&input, b"not a place document").unwrap();
    assert_protected_plan_refusal(&base, &project, &input, &input);
}

#[cfg(windows)]
#[test]
fn plans_refuse_input_case_and_extended_prefix_aliases() {
    let dir = tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (project, input) = sentinel_project(&base);
    let ordinary = dunce::simplified(&input).to_owned();
    for file in [ordinary, base.join("INPUT.RBXL")] {
        assert_protected_plan_refusal(&base, &project, &input, &file);
    }
    for input_alias in [
        dunce::simplified(&input).to_owned(),
        base.join("INPUT.RBXL"),
    ] {
        assert_protected_plan_refusal(&base, &project, &input_alias, &input);
    }
}

fn external_source_project(base: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let (project, input) = sentinel_project(base);
    let source = base.join("external.luau");
    fs_err::write(&source, format!("return '{PAYLOAD_SENTINEL}'")).unwrap();
    fs_err::write(
        project.join("default.project.json"),
        r#"{"name":"Plan","tree":{"$className":"DataModel","ReplicatedStorage":{"$path":"src","Module":{"$path":"../external.luau"}}}}"#,
    )
    .unwrap();
    (project, input, source)
}

#[test]
fn plans_refuse_initially_read_external_source_entries() {
    for alias in ["external.luau", "elsewhere/../external.luau"] {
        let dir = tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (project, input, _) = external_source_project(&base);
        fs_err::create_dir(base.join("elsewhere")).unwrap();
        assert_protected_plan_refusal(&base, &project, &input, &base.join(alias));
    }
}

#[test]
fn plans_refuse_initially_read_external_project_declarations() {
    let dir = tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (project, input, source) = external_source_project(&base);
    let declaration = base.join("external.project.json");
    fs_err::write(
        &declaration,
        r#"{"name":"External","tree":{"$path":"external.luau"}}"#,
    )
    .unwrap();
    fs_err::write(
        project.join("default.project.json"),
        r#"{"name":"Plan","tree":{"$className":"DataModel","ReplicatedStorage":{"$path":"src","Module":{"$path":"../external.project.json"}}}}"#,
    )
    .unwrap();
    // Prove this is an accepted plan, not a different external-mount refusal.
    let output = base.join("allowed.json");
    let before = fixture_tree(&base);
    assert_success(&plan(&project, &input, &output));
    assert_eq!(without(&fixture_tree(&base), &base, &[&output]), before);
    for file in [&source, &declaration] {
        assert_protected_plan_refusal(&base, &project, &input, file);
    }
}

#[cfg(windows)]
#[test]
fn plans_refuse_read_external_source_case_and_prefix_aliases() {
    let dir = tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (project, input, source) = external_source_project(&base);
    for file in [
        dunce::simplified(&source).to_owned(),
        base.join("EXTERNAL.LUAU"),
    ] {
        assert_protected_plan_refusal(&base, &project, &input, &file);
    }
}

#[test]
fn plans_allow_unobserved_entries_and_distinct_input_or_source_hard_links() {
    for target in ["unobserved", "input", "source"] {
        let dir = tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (project, input, source) = external_source_project(&base);
        let file = base.join("plan.json");
        match target {
            "input" => fs_err::hard_link(&input, &file).unwrap(),
            "source" => fs_err::hard_link(&source, &file).unwrap(),
            _ => fs_err::write(&file, b"unobserved payload").unwrap(),
        }
        let before = without(&fixture_tree(&base), &base, &[&file]);
        let mut previous = None;
        for _ in 0..2 {
            assert_success(&plan(&project, &input, &file));
            assert_eq!(without(&fixture_tree(&base), &base, &[&file]), before);
            let bytes = fs_err::read(&file).unwrap();
            let output: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(output["version"], 1);
            if let Some(previous) = previous.replace(bytes.clone()) {
                assert_eq!(bytes, previous);
            }
        }
    }
}

#[test]
fn plans_replace_outside_hard_links_without_changing_project_files() {
    for target in ["src/Old.luau", "default.project.json"] {
        let dir = tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (project, input) = sentinel_project(&base);
        let file = base.join("plan.json");
        fs_err::hard_link(project.join(target), &file).unwrap();
        let before = without(&fixture_tree(&base), &base, &[&file]);

        for _ in 0..2 {
            assert_success(&plan(&project, &input, &file));
            assert_eq!(
                without(&fixture_tree(&base), &base, &[&file]),
                before,
                "Planning changed the project through a hard link to {target}"
            );
            let output: Value = serde_json::from_slice(&fs_err::read(&file).unwrap()).unwrap();
            assert_eq!(output["version"], 1);
        }
    }
}

#[test]
fn plans_describe_changes_without_contents() {
    let dir = tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (project, input) = sentinel_project(&base);
    let file = base.join("plan.json");
    assert_success(&plan(&project, &input, &file));
    let text = fs_err::read_to_string(&file).unwrap();
    assert!(!text.contains(PAYLOAD_SENTINEL), "{text}");
    let plan: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(plan["projectFile"], "default.project.json");
    let added: Vec<_> = plan["addedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(added, ["src/Module.luau"]);
    assert_eq!(plan["removedFiles"], json!(["src/Old.luau"]));
    assert!(plan.get("metadata").is_none(), "{text}");
    // The real write must still carry the payloads the plan leaves out.
    assert_success(&syncback(&project, &input, &[]));
    assert!(fs_err::read_to_string(project.join("src/Module.luau"))
        .unwrap()
        .contains(PAYLOAD_SENTINEL));
}

/// Local inputs use ordinary DOM decoding, not the Studio upload META admission
/// rule. Both generated and other document metadata leave planning and persistence
/// unchanged, and planning must still write only its output file.
#[test]
fn plans_follow_the_write_metadata_rule() {
    for (key, value) in [
        ("ExplicitAutoJoints", "true"),
        ("OtherKey", PAYLOAD_SENTINEL),
    ] {
        let dir = tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (project, input) = sentinel_project(&base);
        let plain = base.join("plain.json");
        let before = fixture_tree(&base);
        assert_success(&plan(&project, &input, &plain));
        assert_eq!(without(&fixture_tree(&base), &base, &[&plain]), before);
        let place = fs_err::read(&input).unwrap();
        fs_err::write(&input, with_leading_metadata(&place, key, value)).unwrap();

        let before = fixture_tree(&base);
        let file = base.join("metadata.json");
        let output = plan(&project, &input, &file);
        assert_success(&output);
        assert!(!stderr(&output).contains(PAYLOAD_SENTINEL));
        assert_eq!(without(&fixture_tree(&base), &base, &[&file]), before);
        assert!(!project.join(".rojo").exists());
        let bytes = fs_err::read(&file).unwrap();
        assert_eq!(bytes, fs_err::read(&plain).unwrap());
        let plan: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(plan.get("metadata").is_none());

        let project_before = fixture_tree(&project);
        let output = syncback(&project, &input, &[]);
        assert_success(&output);
        assert!(!stderr(&output).contains(PAYLOAD_SENTINEL));
        assert_eq!(
            planned_changes(&plan),
            observed_changes(&project_before, &fixture_tree(&project)),
            "{key}"
        );
        assert_eq!(
            fs_err::read_to_string(project.join("src/Module.luau")).unwrap(),
            format!("return '{PAYLOAD_SENTINEL}'")
        );
        assert!(!project.join("src/Old.luau").exists());
    }
}

#[test]
fn plans_refuse_pending_recovery_without_recovering() {
    for pending in [
        ".rojo/relocations/00000000-0000-0000-0000-000000000000/intent.json",
        ".rojo/relayout/interrupted/manifest.json",
        ".rojo/staging/new/Code.luau",
    ] {
        let dir = tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let (project, input) = sentinel_project(&base);
        let journal = project.join(pending);
        fs_err::create_dir_all(journal.parent().unwrap()).unwrap();
        fs_err::write(&journal, "not recovered").unwrap();
        let before = fixture_tree(&base);
        let file = base.join("plan.json");
        let output = plan(&project, &input, &file);
        assert!(!output.status.success());
        let stderr = stderr(&output);
        assert!(stderr.contains("Refused to plan because"), "{stderr}");
        let directory = Path::new(pending).ancestors().nth(2).unwrap();
        assert!(
            stderr.contains(&format!("\"{}\"", directory.display())),
            "{stderr}"
        );
        assert_eq!(fixture_tree(&base), before, "{pending}");
    }

    // Empty recovery directories are not pending, and planning creates no locks.
    let dir = tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (project, input) = sentinel_project(&base);
    for directory in ["relocations", "relayout", "staging"] {
        fs_err::create_dir_all(project.join(".rojo").join(directory)).unwrap();
    }
    let before = fixture_tree(&base);
    let file = base.join("plan.json");
    assert_success(&plan(&project, &input, &file));
    assert_eq!(without(&fixture_tree(&base), &base, &[&file]), before);
}

#[test]
fn plans_refuse_files_inside_the_project_and_dry_runs() {
    let dir = tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let (project, input) = sentinel_project(&base);
    fs_err::create_dir_all(base.join("elsewhere")).unwrap();
    let before = fixture_tree(&base);
    for file in [
        project.join("plan.json"),
        project.join("src/plan.json"),
        project.join("src/Old.luau"),
        base.join("elsewhere/../project/plan.json"),
    ] {
        let output = plan(&project, &input, &file);
        assert!(!output.status.success());
        let stderr = stderr(&output);
        assert!(stderr.contains("inside the project folder"), "{stderr}");
        assert_eq!(fixture_tree(&base), before);
    }

    let file = base.join("plan.json");
    let output = syncback(
        &project,
        &input,
        &[
            OsStr::new("--plan"),
            file.as_os_str(),
            OsStr::new("--dry-run"),
        ],
    );
    assert!(!output.status.success());
    assert!(stderr(&output).contains("cannot be used with"));
    assert!(!file.exists());
    assert_eq!(fixture_tree(&base), before);
}
