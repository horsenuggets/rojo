use std::{
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use librojo::web_api::{
    ManifestEntry, SyncbackFinishRequest, SyncbackFinishResponse, SyncbackInfoResponse,
    SyncbackStartRequest, SyncbackStartResponse,
};
use rbx_dom_weak::{types::Variant, ustr, InstanceBuilder, WeakDom};
use reqwest::{blocking::Client, StatusCode};
use tempfile::tempdir;

use crate::rojo_test::{
    io_util::{KillOnDrop, ROJO_PATH},
    serve_util::{deserialize_msgpack, read_server_port, serialize_msgpack},
    syncback_util::fixture_tree,
};

const PROJECT: &str = r#"{
  "name": "FromStudio",
  "tree": {
    "$className": "DataModel",
    "Lighting": {
      "$properties": {
        "Brightness": 3
      }
    },
    "ReplicatedStorage": {
      "$path": "src/ReplicatedStorage"
    },
    "Workspace": {
      "$path": "src/Workspace"
    }
  }
}
"#;

fn entry(service: &str, name: &str, class_name: &str) -> ManifestEntry {
    ManifestEntry {
        service: service.to_owned(),
        name: name.to_owned(),
        class_name: class_name.to_owned(),
    }
}

/// Builds what the plugin would upload, as the top-level instances of one model
/// buffer, along with its manifest.
fn studio_upload() -> (Vec<u8>, Vec<ManifestEntry>) {
    let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
    let root = dom.root_ref();
    let shared = dom.insert(
        root,
        InstanceBuilder::new("ModuleScript")
            .with_name("Shared")
            .with_property("Source", "return 1"),
    );
    let target = dom.insert(root, InstanceBuilder::new("Part").with_name("Target"));
    let pointer = dom.insert(
        root,
        InstanceBuilder::new("ObjectValue")
            .with_name("Pointer")
            .with_property("Value", Variant::Ref(target)),
    );

    let mut bytes = Vec::new();
    rbx_binary::to_writer(&mut bytes, &dom, &[shared, pointer, target]).unwrap();

    let manifest = vec![
        entry("ReplicatedStorage", "Shared", "ModuleScript"),
        entry("ReplicatedStorage", "Pointer", "ObjectValue"),
        // Studio skips some instances, like `Player` objects, without saying so.
        entry("Workspace", "Skipped", "Part"),
        entry("Workspace", "Target", "Part"),
    ];
    (bytes, manifest)
}

fn wait_for_info(client: &Client, base: &str, process: &mut KillOnDrop) -> SyncbackInfoResponse {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if let Some(status) = process.0.try_wait().unwrap() {
            panic!("rojo syncback exited early with {status}");
        }
        if let Ok(response) = client.get(format!("{base}/api/syncback")).send() {
            return deserialize_msgpack(&response.bytes().unwrap()).unwrap();
        }
        thread::sleep(Duration::from_millis(50));
    }
    panic!("rojo syncback --from-studio didn't start listening in time");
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

fn tree_contents(root: &std::path::Path) -> Vec<(std::path::PathBuf, Option<Vec<u8>>)> {
    walkdir::WalkDir::new(root)
        .sort_by_file_name()
        .into_iter()
        .map(|entry| {
            let entry = entry.unwrap();
            let contents = entry
                .file_type()
                .is_file()
                .then(|| fs_err::read(entry.path()).unwrap());
            (entry.path().to_owned(), contents)
        })
        .collect()
}

#[test]
fn syncback_from_studio_writes_the_uploaded_place() {
    check_studio_upload(false);
}

#[test]
fn syncback_from_studio_skips_generated_document_metadata() {
    check_studio_upload(true);
}

fn check_studio_upload(generated_metadata: bool) {
    let dir = tempdir().unwrap();
    let project = dir.path().canonicalize().unwrap().join("project");
    fs_err::create_dir_all(project.join("src/ReplicatedStorage")).unwrap();
    fs_err::create_dir_all(project.join("src/Workspace")).unwrap();
    fs_err::write(project.join("default.project.json"), PROJECT).unwrap();

    let mut process = KillOnDrop(
        Command::new(ROJO_PATH)
            .args(["--color", "never", "syncback"])
            .arg(&project)
            .args(["--from-studio", "--non-interactive", "--port", "0"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let port = read_server_port(
        process.0.stderr.take().unwrap(),
        "Waiting for Studio on localhost:",
    );

    let client = Client::new();
    let base = format!("http://localhost:{port}");
    let info = wait_for_info(&client, &base, &mut process);
    assert_eq!(info.project_name, "FromStudio");
    let service_names: Vec<_> = info.services.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        service_names,
        ["Lighting", "ReplicatedStorage", "Workspace"]
    );

    // A plugin connecting as if this were `rojo serve` must not get a session,
    // since that would push the project into Studio.
    let serve = client.get(format!("{base}/api/rojo")).send().unwrap();
    assert_eq!(serve.status(), StatusCode::NOT_FOUND);

    let start = || {
        let response = client
            .post(format!("{base}/api/syncback/start"))
            .body(
                serialize_msgpack(SyncbackStartRequest {
                    syncback_id: info.syncback_id,
                })
                .unwrap(),
            )
            .send()
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        deserialize_msgpack::<SyncbackStartResponse>(&response.bytes().unwrap())
            .unwrap()
            .upload_id
    };
    let post_part = |upload_id: u64, index: usize, part: Vec<u8>| {
        client
            .post(format!(
                "{base}/api/syncback/part/{}/{upload_id}/{index}",
                info.syncback_id
            ))
            .body(part)
            .send()
            .unwrap()
            .status()
    };

    let wrong_id = client
        .post(format!("{base}/api/syncback/part/not-the-id/1/0"))
        .body(vec![0])
        .send()
        .unwrap();
    assert_eq!(wrong_id.status(), StatusCode::BAD_REQUEST);
    // Parts are only accepted for an attempt the server started.
    assert_eq!(post_part(1, 0, vec![1]), StatusCode::BAD_REQUEST);

    // An earlier attempt failed partway, leaving a part with a higher index than
    // the retry uses. The retry must not trip over it.
    let failed = start();
    assert_eq!(post_part(failed, 7, vec![1, 2, 3]), StatusCode::OK);
    assert_eq!(
        post_part(failed, 0, vec![0; info.part_size + 1]),
        StatusCode::BAD_REQUEST
    );

    // Parts arrive out of order when the plugin uploads them in parallel.
    let retry = start();
    assert!(retry > failed);
    let (mut bytes, manifest) = studio_upload();
    if generated_metadata {
        bytes = with_leading_metadata(&bytes, "ExplicitAutoJoints", "true");
    }
    let parts: Vec<_> = bytes.chunks(bytes.len().div_ceil(3)).collect();
    for (index, part) in parts.iter().enumerate().rev() {
        assert_eq!(post_part(retry, index, part.to_vec()), StatusCode::OK);
    }

    // A request from the failed attempt that was still in flight is rejected
    // instead of resetting the retry.
    assert_eq!(post_part(failed, 0, vec![1, 2, 3]), StatusCode::BAD_REQUEST);

    let oversized_finish = client
        .post(format!("{base}/api/syncback/finish"))
        .body(vec![0; 16 * 1024 * 1024 + 1])
        .send()
        .unwrap();
    assert_eq!(oversized_finish.status(), StatusCode::BAD_REQUEST);

    let finish = client
        .post(format!("{base}/api/syncback/finish"))
        .body(
            serialize_msgpack(SyncbackFinishRequest {
                syncback_id: info.syncback_id,
                upload_id: retry,
                part_count: parts.len() as u32,
                manifest,
                current_camera: None,
            })
            .unwrap(),
        )
        .send()
        .unwrap();
    assert_eq!(finish.status(), StatusCode::OK);
    let finish: SyncbackFinishResponse = deserialize_msgpack(&finish.bytes().unwrap()).unwrap();
    // Three uploaded instances, plus the three services they were placed in.
    assert_eq!(finish.instance_count, 6);
    assert_eq!(finish.dropped, vec![entry("Workspace", "Skipped", "Part")]);

    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = process.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "rojo syncback didn't exit");
        thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success());

    assert_eq!(
        fs_err::read_to_string(project.join("src/ReplicatedStorage/Shared.luau")).unwrap(),
        "return 1"
    );

    // Studio can't serialize services, so the project's service properties must
    // be left alone instead of being treated as removed.
    let project_file = fs_err::read_to_string(project.join("default.project.json")).unwrap();
    let project_json: serde_json::Value = serde_json::from_str(&project_file).unwrap();
    assert_eq!(
        project_json["tree"]["Lighting"]["$properties"]["Brightness"],
        3
    );

    // Building the synced project must recreate the reference from one service
    // into another.
    let built = dir.path().join("built.rbxl");
    let build = Command::new(ROJO_PATH)
        .args(["--color", "never", "build"])
        .arg(&project)
        .arg("--output")
        .arg(&built)
        .status()
        .unwrap();
    assert!(build.success());
    let mut built_bytes = fs_err::read(&built).unwrap();
    // Generated document metadata is internal, so it is never stored in project or meta
    // files, and Rojo's own builds never emit it.
    assert_ne!(&built_bytes[32..36], b"META");
    for (path, contents) in tree_contents(&project) {
        if let Some(contents) = contents {
            assert!(
                !String::from_utf8_lossy(&contents).contains("ExplicitAutoJoints"),
                "Stored generated metadata in {}",
                path.display()
            );
        }
    }
    let dom = rbx_binary::from_reader(built_bytes.as_slice()).unwrap();
    let pointer = dom
        .descendants()
        .find(|inst| inst.name == "Pointer")
        .expect("Pointer should be built");
    let Some(Variant::Ref(value)) = pointer.properties.get(&ustr("Value")) else {
        panic!("Pointer.Value should be a reference");
    };
    assert_eq!(dom.full_path_of(*value, "."), "Workspace.Target");

    // Local binary inputs keep upstream decoding, which already ignores document
    // metadata, so a Studio-saved file with the generated entry still syncs back.
    if generated_metadata {
        built_bytes = with_leading_metadata(&built_bytes, "ExplicitAutoJoints", "true");
        fs_err::write(&built, &built_bytes).unwrap();
    }

    let reexport = Command::new(ROJO_PATH)
        .args(["--color", "never", "syncback"])
        .arg(&project)
        .arg("--input")
        .arg(&built)
        .arg("--non-interactive")
        .output()
        .unwrap();
    assert!(
        reexport.status.success(),
        "{}",
        String::from_utf8_lossy(&reexport.stderr)
    );
    assert_eq!(
        fs_err::read_to_string(project.join("default.project.json")).unwrap(),
        project_file
    );
    let rebuilt = dir.path().join("rebuilt.rbxl");
    let build = Command::new(ROJO_PATH)
        .args(["--color", "never", "build"])
        .arg(&project)
        .arg("--output")
        .arg(&rebuilt)
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let rebuilt_bytes = fs_err::read(&rebuilt).unwrap();
    assert_ne!(&rebuilt_bytes[32..36], b"META");
    let dom = rbx_binary::from_reader(rebuilt_bytes.as_slice()).unwrap();
    let pointer = dom
        .descendants()
        .find(|instance| instance.name == "Pointer")
        .unwrap();
    let Some(Variant::Ref(target)) = pointer.properties.get(&ustr("Value")) else {
        panic!("Missing reference")
    };
    assert_eq!(dom.full_path_of(*target, "."), "Workspace.Target");
    assert_eq!(
        fs_err::read_to_string(project.join("src/ReplicatedStorage/Shared.luau")).unwrap(),
        "return 1"
    );
}

#[test]
fn scoped_studio_capture_preserves_excluded_files_and_writes_ordinary_storage() {
    check_excluded_capture(false, false);
}

#[test]
fn scoped_studio_capture_refuses_partial_model_rewrites_without_writes() {
    check_excluded_capture(true, false);
}

#[test]
fn scoped_studio_capture_refuses_parent_order_of_excluded_files_without_writes() {
    check_excluded_capture(false, true);
}

fn check_excluded_capture(model: bool, ordered_exclusions: bool) {
    let dir = tempdir().unwrap();
    let project = dir.path().canonicalize().unwrap().join("project");
    fs_err::create_dir_all(project.join("storage")).unwrap();
    fs_err::create_dir_all(project.join("workspace")).unwrap();
    for (name, contents) in [
        ("LocalConfig.luau", "return 'excluded fixture one'"),
        ("LocalConfig.__2.luau", "return 'excluded fixture two'"),
        ("Removed.luau", "return 'old fixture'"),
    ] {
        fs_err::write(project.join("storage").join(name), contents).unwrap();
        fs_err::write(
            project
                .join("storage")
                .join(std::path::Path::new(name).with_extension("meta.json")),
            br#"{"attributes":{}}"#,
        )
        .unwrap();
    }
    fs_err::write(
        project.join("storage/LocalConfig.__2.meta.json"),
        br#"{"name":"LocalConfig","attributes":{}}"#,
    )
    .unwrap();
    if ordered_exclusions {
        fs_err::write(
            project.join("storage/init.meta.jsonc"),
            br#"{
                // The second duplicate must remain first on the next build.
                "childOrder": [
                    {"file":"LocalConfig.__2.luau"},
                    {"file":"LocalConfig.luau"}
                ]
            }"#,
        )
        .unwrap();
    }
    let storage_path = if model {
        let dom = WeakDom::new(
            InstanceBuilder::new("Folder").with_child(
                InstanceBuilder::new("ModuleScript")
                    .with_name("LocalConfig")
                    .with_property("Attributes", rbx_dom_weak::types::Attributes::new())
                    .with_property("Source", "return 'excluded model fixture'"),
            ),
        );
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, &[dom.root_ref()]).unwrap();
        fs_err::write(project.join("storage.rbxm"), bytes).unwrap();
        "storage.rbxm"
    } else {
        "storage"
    };
    let project_json = serde_json::json!({
        "name": "ScopedCapture", "tree": {
            "$className": "DataModel",
            "ServerStorage": { "$path": storage_path },
            "Workspace": { "$path": "workspace" }
        }
    });
    fs_err::write(
        project.join("default.project.json"),
        serde_json::to_vec(&project_json).unwrap(),
    )
    .unwrap();
    let before = fixture_tree(&project);
    let capture = || {
        let before = fixture_tree(&project);
        let mut process = KillOnDrop(
            Command::new(ROJO_PATH)
                .args(["--color", "never", "syncback"])
                .arg(&project)
                .args([
                    "--from-studio",
                    "--non-interactive",
                    "--port",
                    "0",
                    "--exclude-studio-child",
                    "ServerStorage/LocalConfig",
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let port = read_server_port(
            process.0.stderr.take().unwrap(),
            "Waiting for Studio on localhost:",
        );
        let client = Client::new();
        let base = format!("http://localhost:{port}");
        let info = wait_for_info(&client, &base, &mut process);
        // The old plugin compares its ordinary revision before collecting anything.
        assert_eq!(info.protocol_version, 14);
        assert_ne!(info.protocol_version, 12);
        let storage = info
            .services
            .iter()
            .find(|service| service.name == "ServerStorage")
            .unwrap();
        assert_eq!(storage.excluded_children, ["LocalConfig"]);
        assert!(info
            .services
            .iter()
            .find(|service| service.name == "Workspace")
            .unwrap()
            .excluded_children
            .is_empty());
        let response = client
            .post(format!("{base}/api/syncback/start"))
            .body(
                serialize_msgpack(SyncbackStartRequest {
                    syncback_id: info.syncback_id,
                })
                .unwrap(),
            )
            .send()
            .unwrap();
        let upload_id = deserialize_msgpack::<SyncbackStartResponse>(&response.bytes().unwrap())
            .unwrap()
            .upload_id;
        // An excluded manifest entry is invalid even if native serialization dropped it.
        let rejected = client
            .post(format!("{base}/api/syncback/finish"))
            .body(
                serialize_msgpack(SyncbackFinishRequest {
                    syncback_id: info.syncback_id,
                    upload_id,
                    part_count: 0,
                    manifest: vec![entry("ServerStorage", "LocalConfig", "ModuleScript")],
                    current_camera: None,
                })
                .unwrap(),
            )
            .send()
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        assert_eq!(fixture_tree(&project), before);

        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let kept = dom.insert(
            dom.root_ref(),
            InstanceBuilder::new("ModuleScript")
                .with_name("Kept")
                .with_property("Attributes", rbx_dom_weak::types::Attributes::new())
                .with_property("Source", "return 'ordinary storage fixture'"),
        );
        let backup = dom.insert(
            dom.root_ref(),
            InstanceBuilder::new("ModuleScript")
                .with_name("LocalConfigBackup")
                .with_property("Attributes", rbx_dom_weak::types::Attributes::new())
                .with_property("Source", "return 'backup fixture'"),
        );
        let pointer = dom.insert(
            dom.root_ref(),
            InstanceBuilder::new("ObjectValue")
                .with_name("LocalConfig")
                .with_property("Value", Variant::Ref(kept)),
        );
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, &[backup, kept, pointer]).unwrap();
        assert_eq!(
            client
                .post(format!(
                    "{base}/api/syncback/part/{}/{upload_id}/0",
                    info.syncback_id
                ))
                .body(bytes)
                .send()
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            client
                .post(format!("{base}/api/syncback/finish"))
                .body(
                    serialize_msgpack(SyncbackFinishRequest {
                        syncback_id: info.syncback_id,
                        upload_id,
                        part_count: 1,
                        manifest: vec![
                            entry("ServerStorage", "LocalConfigBackup", "ModuleScript"),
                            entry("ServerStorage", "Kept", "ModuleScript"),
                            entry("Workspace", "LocalConfig", "ObjectValue")
                        ],
                        current_camera: None,
                    })
                    .unwrap()
                )
                .send()
                .unwrap()
                .status(),
            StatusCode::OK
        );
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = process.0.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < deadline, "scoped syncback did not exit");
            thread::sleep(Duration::from_millis(50));
        }
    };
    let status = capture();
    assert_eq!(status.success(), !(model || ordered_exclusions));
    if model || ordered_exclusions {
        assert_eq!(fixture_tree(&project), before);
        return;
    }
    let after = fixture_tree(&project);
    for path in [
        "storage/LocalConfig.luau",
        "storage/LocalConfig.__2.luau",
        "storage/LocalConfig.__2.meta.json",
        "default.project.json",
    ] {
        assert_eq!(
            after.get(std::path::Path::new(path)),
            before.get(std::path::Path::new(path)),
            "{path}"
        );
    }
    assert!(!project.join("storage/Removed.luau").exists());
    assert_eq!(
        fs_err::read_to_string(project.join("storage/Kept.luau")).unwrap(),
        "return 'ordinary storage fixture'"
    );
    assert!(project.join("storage/LocalConfigBackup.luau").exists());
    let built = dir.path().join("scoped.rbxl");
    let output = Command::new(ROJO_PATH)
        .arg("build")
        .arg(&project)
        .arg("--output")
        .arg(&built)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let built = rbx_binary::from_reader(fs_err::read(built).unwrap().as_slice()).unwrap();
    assert_eq!(
        built
            .descendants()
            .filter(|instance| instance.name == "LocalConfig"
                && built
                    .get_by_ref(instance.parent())
                    .is_some_and(|parent| parent.name == "ServerStorage"))
            .count(),
        2
    );
    let pointer = built
        .descendants()
        .find(|instance| instance.class == "ObjectValue")
        .unwrap();
    let Some(Variant::Ref(target)) = pointer.properties.get(&ustr("Value")) else {
        panic!("Missing cross-service reference");
    };
    assert_eq!(built.full_path_of(*target, "."), "ServerStorage.Kept");

    // A successful capture records only included sources. That order must not
    // prevent an identical partial capture from succeeding without changes.
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs_err::read(project.join("storage/init.meta.json")).unwrap())
            .unwrap();
    assert_eq!(
        metadata["childOrder"],
        serde_json::json!([{"file":"LocalConfigBackup.luau"}, {"file":"Kept.luau"}])
    );
    let before_repeat = fixture_tree(&project);
    assert!(capture().success());
    assert_eq!(fixture_tree(&project), before_repeat);
}

/// Plans the uploaded place after receiving it, writing only the plan file.
#[test]
fn syncback_from_studio_plans_the_uploaded_place_without_writing() {
    let dir = tempdir().unwrap();
    let base = dir.path().canonicalize().unwrap();
    let project = base.join("project");
    fs_err::create_dir_all(project.join("src/ReplicatedStorage")).unwrap();
    fs_err::create_dir_all(project.join("src/Workspace")).unwrap();
    fs_err::write(project.join("default.project.json"), PROJECT).unwrap();
    let plan = base.join("plan.json");
    let before = fixture_tree(&base);

    let mut process = KillOnDrop(
        Command::new(ROJO_PATH)
            .args(["--color", "never", "syncback"])
            .arg(&project)
            .args([
                "--from-studio",
                "--non-interactive",
                "--port",
                "0",
                "--plan",
            ])
            .arg(&plan)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let port = read_server_port(
        process.0.stderr.take().unwrap(),
        "Waiting for Studio on localhost:",
    );
    let client = Client::new();
    let base_url = format!("http://localhost:{port}");
    let info = wait_for_info(&client, &base_url, &mut process);
    let start = client
        .post(format!("{base_url}/api/syncback/start"))
        .body(
            serialize_msgpack(SyncbackStartRequest {
                syncback_id: info.syncback_id,
            })
            .unwrap(),
        )
        .send()
        .unwrap();
    assert_eq!(start.status(), StatusCode::OK);
    let upload_id = deserialize_msgpack::<SyncbackStartResponse>(&start.bytes().unwrap())
        .unwrap()
        .upload_id;
    let (bytes, manifest) = studio_upload();
    let part = client
        .post(format!(
            "{base_url}/api/syncback/part/{}/{upload_id}/0",
            info.syncback_id
        ))
        .body(bytes)
        .send()
        .unwrap();
    assert_eq!(part.status(), StatusCode::OK);
    let finish = client
        .post(format!("{base_url}/api/syncback/finish"))
        .body(
            serialize_msgpack(SyncbackFinishRequest {
                syncback_id: info.syncback_id,
                upload_id,
                part_count: 1,
                manifest,
                current_camera: None,
            })
            .unwrap(),
        )
        .send()
        .unwrap();
    assert_eq!(finish.status(), StatusCode::OK);

    let deadline = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = process.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "rojo syncback didn't exit");
        thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success());

    let mut after = fixture_tree(&base);
    let plan_bytes = after
        .remove(plan.strip_prefix(&base).unwrap())
        .flatten()
        .unwrap();
    assert_eq!(after, before);
    let plan: serde_json::Value = serde_json::from_slice(&plan_bytes).unwrap();
    assert!(!String::from_utf8(plan_bytes).unwrap().contains("return 1"));
    let added: Vec<_> = plan["addedFiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert!(
        added.contains(&"src/ReplicatedStorage/Shared.luau"),
        "{added:?}"
    );
}
