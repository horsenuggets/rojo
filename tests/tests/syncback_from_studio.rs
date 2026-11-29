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

#[test]
fn syncback_from_studio_writes_the_uploaded_place() {
    check_studio_document_roundtrip(None);
}

#[test]
fn native_document_metadata_survives_upload_and_fresh_cli_processes() {
    check_studio_document_roundtrip(Some(&[]));
    check_studio_document_roundtrip(Some(&[["key", "first"], ["é", "\0\r\n"], ["key", "last"]]));
}

fn check_studio_document_roundtrip(metadata: Option<&[[&str; 2]]>) {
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
    let expected_metadata = metadata.map(|entries| {
        let mut payload = (entries.len() as u32).to_le_bytes().to_vec();
        for entry in entries {
            for value in entry {
                payload.extend_from_slice(&(value.len() as u32).to_le_bytes());
                payload.extend_from_slice(value.as_bytes());
            }
        }
        let mut with_metadata = bytes[..32].to_vec();
        with_metadata.extend_from_slice(b"META");
        with_metadata.extend_from_slice(&0_u32.to_le_bytes());
        with_metadata.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        with_metadata.extend_from_slice(&0_u32.to_le_bytes());
        with_metadata.extend_from_slice(&payload);
        with_metadata.extend_from_slice(&bytes[32..]);
        bytes = with_metadata;
        payload
    });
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
    let built_bytes = fs_err::read(&built).unwrap();
    assert_eq!(leading_metadata_payload(&built_bytes), expected_metadata);
    assert_eq!(
        project_json.get("nativeDocumentMetadata").cloned(),
        metadata.map(|entries| serde_json::to_value(entries).unwrap())
    );
    let dom = rbx_binary::from_reader(built_bytes.as_slice()).unwrap();
    let pointer = dom
        .descendants()
        .find(|inst| inst.name == "Pointer")
        .expect("Pointer should be built");
    let Some(Variant::Ref(value)) = pointer.properties.get(&ustr("Value")) else {
        panic!("Pointer.Value should be a reference");
    };
    assert_eq!(dom.full_path_of(*value, "."), "Workspace.Target");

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
    assert_eq!(leading_metadata_payload(&rebuilt_bytes), expected_metadata);
    let document = librojo::NativeDocument::from_binary(&rebuilt_bytes).unwrap();
    let pointer = document
        .dom
        .descendants()
        .find(|instance| instance.name == "Pointer")
        .unwrap();
    let Some(Variant::Ref(target)) = pointer.properties.get(&ustr("Value")) else {
        panic!("Missing reference")
    };
    assert_eq!(document.dom.full_path_of(*target, "."), "Workspace.Target");
    assert_eq!(
        fs_err::read_to_string(project.join("src/ReplicatedStorage/Shared.luau")).unwrap(),
        "return 1"
    );

    if metadata.is_some() {
        let xml = dir.path().join("unchanged.rbxlx");
        fs_err::write(&xml, "unchanged output").unwrap();
        let build = Command::new(ROJO_PATH)
            .args(["--color", "never", "build"])
            .arg(&project)
            .arg("--output")
            .arg(&xml)
            .output()
            .unwrap();
        assert!(!build.status.success());
        assert_eq!(fs_err::read_to_string(&xml).unwrap(), "unchanged output");
    }
}

fn leading_metadata_payload(bytes: &[u8]) -> Option<Vec<u8>> {
    if &bytes[32..36] != b"META" {
        return None;
    }
    let compressed = u32::from_le_bytes(bytes[36..40].try_into().unwrap()) as usize;
    let decoded = u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
    assert_eq!(&bytes[44..48], &[0; 4]);
    if compressed == 0 {
        Some(bytes[48..48 + decoded].to_vec())
    } else {
        Some(lz4_flex::block::decompress(&bytes[48..48 + compressed], decoded).unwrap())
    }
}
