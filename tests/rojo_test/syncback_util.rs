use std::{
    collections::BTreeMap,
    io::Write as _,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use insta::{assert_snapshot, assert_yaml_snapshot};
use tempfile::tempdir;

use crate::rojo_test::io_util::SYNCBACK_TESTS_PATH;

use super::io_util::{copy_recursive, ROJO_PATH};

const INPUT_FILE_PROJECT: &str = "input-project";
const INPUT_FILE_PLACE: &str = "input.rbxl";
const INPUT_FILE_MODEL: &str = "input.rbxm";

/// Convenience method to run a `rojo syncback` test.
///
/// Test projects should be defined in the `syncback-tests` folder; their filename
/// should be given as the first parameter.
///
/// The passed in callback is where the actual test body should go. Setup and
/// cleanup happens automatically.
pub fn run_syncback_test(name: &str, callback: impl FnOnce(&Path)) {
    run_syncback_test_with_setup(name, |_| {}, callback);
}

/// Adapt only a temporary fixture copy while retaining its existing graph snapshots.
pub fn run_syncback_test_with_setup(
    name: &str,
    setup: impl FnOnce(&Path),
    callback: impl FnOnce(&Path),
) {
    run_syncback_fixture(name, setup, false, false, |project_path, output| {
        assert_syncback_succeeded(output);

        let mut settings = insta::Settings::new();
        let snapshot_path = Path::new(SYNCBACK_TESTS_PATH)
            .parent()
            .unwrap()
            .join("syncback-test-snapshots");
        settings.set_snapshot_path(snapshot_path);
        settings.set_sort_maps(true);

        settings.bind(|| {
            assert_snapshot!(
                format!("{name}-stdout"),
                String::from_utf8_lossy(&output.stdout)
            );
        });

        settings.bind(|| callback(project_path));
    });
}

/// Refusals must leave every file and directory intact, including ignored content.
/// With `plan`, the same refusal must also happen in plan mode without a plan file.
pub fn run_syncback_refusal_test(name: &str, diagnostics: &[&str]) {
    for plan in [false, true] {
        run_syncback_fixture(
            name,
            |_| {},
            true,
            plan,
            |project_path, output| {
                assert!(!output.status.success());
                assert!(output.stdout.is_empty());
                let stderr = String::from_utf8_lossy(&output.stderr).replace('\\', "/");
                for &diagnostic in diagnostics {
                    assert!(stderr.contains(diagnostic), "{stderr}");
                }
                assert!(!plan_path(project_path).exists());
            },
        );
    }
}

/// Where fixture runs with `--plan` write, beside the project rather than inside it.
fn plan_path(project_path: &Path) -> PathBuf {
    project_path.with_extension("plan.json")
}

// This independent test oracle includes ignored bytes, empty directories and private
// recovery state, so production exclusions cannot hide changes made by a refusal.
pub fn fixture_tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .map(|entry| {
            let entry = entry.unwrap();
            assert!(!entry.file_type().is_symlink());
            let contents = entry
                .file_type()
                .is_file()
                .then(|| fs_err::read(entry.path()).unwrap());
            (
                entry.path().strip_prefix(root).unwrap().to_owned(),
                contents,
            )
        })
        .collect()
}

fn run_syncback_fixture(
    name: &str,
    setup: impl FnOnce(&Path),
    expect_refusal: bool,
    plan: bool,
    callback: impl FnOnce(&Path, &Output),
) {
    let _ = env_logger::try_init();
    let fixture_path = Path::new(SYNCBACK_TESTS_PATH).join(name);
    let fixture_before = fixture_tree(&fixture_path);

    // let working_dir = get_working_dir_path();

    let source_path = Path::new(SYNCBACK_TESTS_PATH)
        .join(name)
        .join(INPUT_FILE_PROJECT);
    // We want to support both rbxls and rbxms as input
    let input_file = {
        let mut path = Path::new(SYNCBACK_TESTS_PATH)
            .join(name)
            .join(INPUT_FILE_PLACE);
        if !path.exists() {
            path.set_file_name(INPUT_FILE_MODEL);
        }
        path
    };

    let test_dir = tempdir().expect("Couldn't create temporary directory");
    let project_path = test_dir
        .path()
        .canonicalize()
        .expect("Couldn't canonicalize temporary directory path")
        .join(name);

    let source_is_file = fs_err::metadata(&source_path).unwrap().is_file();

    if source_is_file {
        fs_err::copy(&source_path, &project_path).expect("couldn't copy project file");
    } else {
        fs_err::create_dir(&project_path).expect("Couldn't create temporary project subdirectory");

        copy_recursive(&source_path, &project_path)
            .expect("Couldn't copy project to temporary directory");
    };

    setup(&project_path);
    let project_before = expect_refusal.then(|| fixture_tree(&project_path));

    let mut command = Command::new(ROJO_PATH);
    // I don't really understand why setting the working directory breaks this, but it does.
    // It's a bit concerning but I'm more interested in writing tests than debugging it right now.
    // TODO: Figure out why and fix it.
    // command.current_dir(working_dir);
    command.args([
        "--color",
        "never",
        "syncback",
        project_path.to_str().unwrap(),
        "--input",
        input_file.to_str().unwrap(),
        "--non-interactive",
        "--list",
    ]);
    if plan {
        command.arg("--plan").arg(plan_path(&project_path));
    }
    let output = command.output().expect("Couldn't spawn syncback process");

    assert_eq!(fixture_tree(&fixture_path), fixture_before);
    if let Some(project_before) = project_before {
        assert_eq!(fixture_tree(&project_path), project_before);
    }
    callback(&project_path, &output);
}

fn assert_syncback_succeeded(output: &std::process::Output) {
    if !output.status.success() {
        let mut lock = std::io::stderr().lock();
        writeln!(
            lock,
            "Rojo exited with status code {:?}",
            output.status.code()
        )
        .unwrap();
        writeln!(lock, "Stdout from process:").unwrap();
        lock.write_all(&output.stdout).unwrap();
        writeln!(lock, "Stderr from process:").unwrap();
        lock.write_all(&output.stderr).unwrap();

        panic!("Rojo syncback failed");
    }
}

pub fn snapshot_rbxm(name: &str, input: Vec<u8>, file_name: &str) {
    assert_yaml_snapshot!(
        name,
        rbx_binary::text_format::DecodedModel::from_reader(input.as_slice()),
        file_name
    );
}

#[test]
fn process_failure_unwinds_owned_resources_without_aborting_the_harness() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Dropped<'a>(&'a AtomicBool);
    impl Drop for Dropped<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let directory = tempdir().unwrap();
    let missing = directory.path().join("missing.project.json");
    for success in [false, true] {
        let mut command = Command::new(ROJO_PATH);
        if success {
            command.arg("--version");
        } else {
            command.arg("build").arg(&missing);
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.success(), success);
        let dropped = AtomicBool::new(false);
        let result = std::panic::catch_unwind(|| {
            let _owned = Dropped(&dropped);
            assert_syncback_succeeded(&output);
        });
        assert_eq!(result.is_ok(), success);
        assert!(dropped.load(Ordering::SeqCst));
    }
}
