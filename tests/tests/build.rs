use std::{fs, path::Path, process::Command};

use insta::assert_snapshot;
use tempfile::tempdir;

use crate::rojo_test::io_util::{get_working_dir_path, BUILD_TESTS_PATH, ROJO_PATH};

macro_rules! gen_build_tests {
    ( $($test_name: ident,)* ) => {
        $(
            paste::item! {
                #[test]
                fn [<build_ $test_name>]() {
                    let _ = env_logger::try_init();

                    run_build_test(stringify!($test_name));
                }
            }
        )*
    };
}

gen_build_tests! {
    init_csv_with_children,
    attributes,
    client_in_folder,
    client_init,
    csv_bug_145,
    csv_bug_147,
    csv_in_folder,
    deep_nesting,
    gitkeep,
    ignore_glob_inner,
    ignore_glob_nested,
    ignore_glob_spec,
    infer_service_name,
    infer_starter_player,
    init_meta_class_name,
    init_meta_properties,
    init_with_children,
    issue_546,
    json_as_lua,
    json_model_in_folder,
    json_model_legacy_name,
    module_in_folder,
    module_init,
    nested_runcontext,
    optional,
    project_composed_default,
    project_composed_file,
    project_root_name,
    rbxm_in_folder,
    rbxmx_in_folder,
    rbxmx_ref,
    script_meta_disabled,
    server_in_folder,
    server_init,
    txt,
    txt_in_folder,
    unresolved_values,
    weldconstraint,
    sync_rule_alone,
    sync_rule_complex,
    sync_rule_nested_projects,
    no_name_default_project,
    no_name_project,
    no_name_top_level_project,
    plugin_init,
}

#[test]
fn parallel_build_matches_serial_build() {
    let input = tempdir().unwrap();
    fs::write(
        input.path().join("default.project.json"),
        r#"{
        "name": "ParallelBuildTest",
        "tree": { "$className": "DataModel", "ReplicatedStorage": { "$path": "Source" } }
    }"#,
    )
    .unwrap();
    for group in 0..16 {
        let directory = input.path().join(format!("Source/Group{group:02}"));
        fs::create_dir_all(&directory).unwrap();
        fs::write(
            directory.join("init.meta.json"),
            r#"{ "className": "Model" }"#,
        )
        .unwrap();
        for child in 0..16 {
            fs::write(
                directory.join(format!("Child{child:02}.luau")),
                format!("return {group} * 16 + {child}\n"),
            )
            .unwrap();
        }
    }
    let mut expected = None;
    for workers in [1, 2, 4] {
        let output_path = input.path().join(format!("output-{workers}.rbxl"));
        let output = Command::new(ROJO_PATH)
            .arg("build")
            .arg(input.path())
            .arg("--jobs")
            .arg(workers.to_string())
            .arg("--output")
            .arg(&output_path)
            .current_dir(get_working_dir_path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = fs::read(output_path).unwrap();
        match &expected {
            None => expected = Some(bytes),
            Some(expected) => assert_eq!(*expected, bytes),
        }
    }
}

#[test]
fn child_order_cli_build_interleaves_sources_and_appends_only_existing_children() {
    use rbx_dom_weak::types::Variant;

    let input = tempdir().unwrap();
    let source = input.path().join("Source");
    fs::create_dir_all(source.join("Zed")).unwrap();
    fs::write(source.join("Zed/init.luau"), "return 3").unwrap();
    fs::write(source.join("Twin.luau"), "return 1").unwrap();
    fs::write(source.join("Twin.__2.luau"), "return 2").unwrap();
    fs::write(source.join("Twin.__2.meta.json"), r#"{"name":"Twin"}"#).unwrap();
    for name in ["Alpha", "Beta", "Delta", "Gamma"] {
        fs::write(source.join(format!("{name}.luau")), "return 0").unwrap();
    }
    fs::write(
        source.join("init.meta.json"),
        serde_json::to_vec(&serde_json::json!({
            "children": [
                {"className": "Folder", "name": "Twin"},
                {"className": "Folder", "name": "Inline"}
            ],
            "childOrder": [
                {"file": "Zed"}, {"inline": 0}, {"file": "Twin.luau"},
                {"inline": 1}, {"file": "Twin.__2.luau"}, {"file": "Removed.luau"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    fs::write(
        input.path().join("default.project.json"),
        r#"{"name":"ChildOrder","tree":{"$path":"Source"}}"#,
    )
    .unwrap();
    for removed in [false, true] {
        if removed {
            fs::remove_file(source.join("Twin.luau")).unwrap();
            fs::write(source.join("Aardvark.luau"), "return 4").unwrap();
        }
        for workers in [1, 4] {
            let output_path = input.path().join("rebuilt.rbxm");
            let output = Command::new(ROJO_PATH)
                .arg("build")
                .arg(input.path())
                .arg("--jobs")
                .arg(workers.to_string())
                .arg("--output")
                .arg(&output_path)
                .current_dir(get_working_dir_path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let dom = rbx_binary::from_reader(fs::File::open(output_path).unwrap()).unwrap();
            let root = dom.get_by_ref(dom.root().children()[0]).unwrap();
            let children: Vec<_> = root
                .children()
                .iter()
                .map(|child| dom.get_by_ref(*child).unwrap())
                .collect();
            let names: Vec<_> = children.iter().map(|child| child.name.as_str()).collect();
            let expected = if removed {
                vec![
                    "Zed", "Twin", "Inline", "Twin", "Aardvark", "Alpha", "Beta", "Delta", "Gamma",
                ]
            } else {
                vec![
                    "Zed", "Twin", "Twin", "Inline", "Twin", "Alpha", "Beta", "Delta", "Gamma",
                ]
            };
            assert_eq!(names, expected);
            assert_eq!(children[1].class, "Folder");
            let second_twin = if removed { 3 } else { 4 };
            assert_eq!(
                children[second_twin].properties.get(&"Source".into()),
                Some(&Variant::String("return 2".into()))
            );
        }
    }
}

#[test]
fn child_order_cli_export_and_build_preserve_native_order() {
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    let input = tempdir().unwrap();
    let project = input.path().join("project");
    fs::create_dir_all(project.join("Source")).unwrap();
    fs::write(
        project.join("default.project.json"),
        r#"{
            "name":"ChildOrder", "tree":{"$path":"Source"},
            "syncbackRules":{"instancesAsDirectories":true}
        }"#,
    )
    .unwrap();
    let dom = WeakDom::new(
        InstanceBuilder::new("Folder")
            .with_name("ChildOrder")
            .with_child(
                InstanceBuilder::new("ModuleScript")
                    .with_name("Packet")
                    .with_property("Source", "return 9")
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name("Zed")
                            .with_property("Source", "return 1"),
                    )
                    .with_child(InstanceBuilder::new("Folder").with_name("Alpha"))
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name("Twin")
                            .with_property("Source", "return 2"),
                    )
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name("Twin")
                            .with_property("Source", "return 3")
                            .with_child(InstanceBuilder::new("Folder").with_name("Child")),
                    )
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name("bad/name")
                            .with_property("Source", "return 4"),
                    ),
            )
            .with_child(InstanceBuilder::new("Folder").with_name("AlphaRoot")),
    );
    let native = input.path().join("native.rbxm");
    rbx_binary::to_writer(fs::File::create(&native).unwrap(), &dom, &[dom.root_ref()]).unwrap();
    let export = || {
        let output = Command::new(ROJO_PATH)
            .arg("syncback")
            .arg(&project)
            .arg("--input")
            .arg(&native)
            .arg("--non-interactive")
            .current_dir(get_working_dir_path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    export();
    let root_metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(project.join("Source/init.meta.json")).unwrap()).unwrap();
    assert_eq!(
        root_metadata,
        serde_json::json!({"childOrder": [{"file": "Packet"}, {"file": "AlphaRoot"}]})
    );
    let metadata: serde_json::Value =
        serde_json::from_slice(&fs::read(project.join("Source/Packet/init.meta.json")).unwrap())
            .unwrap();
    assert_eq!(metadata["childOrder"].as_array().unwrap().len(), 5);
    assert_eq!(
        metadata["childOrder"][0],
        serde_json::json!({"file":"Zed.luau"})
    );
    assert_eq!(
        metadata["childOrder"][3],
        serde_json::json!({"file":"Twin.__2"})
    );
    assert!(metadata.get("children").is_none());
    assert!(metadata["properties"].get("Source").is_none());
    for selector in metadata["childOrder"].as_array().unwrap() {
        assert!(project
            .join("Source/Packet")
            .join(selector["file"].as_str().unwrap())
            .exists());
    }
    let first_export = crate::rojo_test::package_sources::files(&project);
    export();
    assert_eq!(
        crate::rojo_test::package_sources::files(&project),
        first_export
    );
    let rebuilt = input.path().join("rebuilt.rbxm");
    let build = Command::new(ROJO_PATH)
        .arg("build")
        .arg(&project)
        .arg("--output")
        .arg(&rebuilt)
        .current_dir(get_working_dir_path())
        .output()
        .unwrap();
    assert!(
        build.status.success(),
        "{}",
        String::from_utf8_lossy(&build.stderr)
    );
    let decoded = rbx_binary::from_reader(fs::File::open(rebuilt).unwrap()).unwrap();
    let root = decoded
        .descendants()
        .find(|instance| instance.name == "ChildOrder")
        .unwrap();
    assert_eq!(
        root.children()
            .iter()
            .map(|id| decoded.get_by_ref(*id).unwrap().name.as_str())
            .collect::<Vec<_>>(),
        ["Packet", "AlphaRoot"]
    );
    let packet = decoded
        .descendants()
        .find(|instance| instance.name == "Packet")
        .unwrap();
    let children: Vec<_> = packet
        .children()
        .iter()
        .map(|child| decoded.get_by_ref(*child).unwrap())
        .collect();
    assert_eq!(
        children
            .iter()
            .map(|child| child.name.as_str())
            .collect::<Vec<_>>(),
        ["Zed", "Alpha", "Twin", "Twin", "bad/name"]
    );
    assert!(children[2].children().is_empty());
    assert_eq!(children[3].children().len(), 1);
}

/// Exercise the CLI, not a prediction of the middleware selected for each child.
#[test]
fn child_order_cli_finalizes_directory_fallback_destinations() {
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    for (format, extension) in [("0", "rbxm"), ("1", "rbxmx"), ("2", "model.json")] {
        let input = tempdir().unwrap();
        let project = input.path().join("project");
        fs::create_dir_all(project.join("Source")).unwrap();
        fs::write(
            project.join("default.project.json"),
            r#"{"name":"ChildOrder","tree":{"$path":"Source"}}"#,
        )
        .unwrap();
        let dom = WeakDom::new(
            InstanceBuilder::new("Folder")
                .with_name("ChildOrder")
                .with_child(
                    InstanceBuilder::new("Folder")
                        .with_name("Zed")
                        .with_child(InstanceBuilder::new("Folder").with_name("Twin"))
                        .with_child(InstanceBuilder::new("Folder").with_name("Twin")),
                )
                .with_child(
                    InstanceBuilder::new("ModuleScript")
                        .with_name("Alpha")
                        .with_property("Source", "return 7"),
                ),
        );
        let native = input.path().join("native.rbxm");
        rbx_binary::to_writer(fs::File::create(&native).unwrap(), &dom, &[dom.root_ref()]).unwrap();
        let export = |native: &Path| {
            let output = Command::new(ROJO_PATH)
                .env("ROJO_SYNCBACK_DEBUG", format)
                .arg("syncback")
                .arg(&project)
                .arg("--input")
                .arg(native)
                .arg("--non-interactive")
                .current_dir(get_working_dir_path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        export(&native);
        assert!(project.join(format!("Source/Zed.{extension}")).is_file());
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(project.join("Source/init.meta.json")).unwrap())
                .unwrap();
        assert_eq!(
            metadata["childOrder"],
            serde_json::json!([
                {"file": format!("Zed.{extension}")}, {"file": "Alpha.luau"}
            ])
        );
        let first = crate::rojo_test::package_sources::files(&project);
        let rebuilt = input.path().join("rebuilt.rbxm");
        let output = Command::new(ROJO_PATH)
            .arg("build")
            .arg(&project)
            .arg("--output")
            .arg(&rebuilt)
            .current_dir(get_working_dir_path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let decoded = rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
        let root = decoded.get_by_ref(decoded.root().children()[0]).unwrap();
        assert_eq!(
            root.children()
                .iter()
                .map(|id| decoded.get_by_ref(*id).unwrap().name.as_str())
                .collect::<Vec<_>>(),
            ["Zed", "Alpha"]
        );
        export(&native);
        assert_eq!(crate::rojo_test::package_sources::files(&project), first);
        export(&rebuilt);
        assert_eq!(crate::rojo_test::package_sources::files(&project), first);
    }
}

fn inline_fallback_identity_cli(nested_id: bool, native_carrier: bool) {
    use rbx_dom_weak::{types::Attributes, InstanceBuilder, WeakDom};

    let mut failures = Vec::new();
    for (format, extension) in [("0", "rbxm"), ("1", "rbxmx"), ("2", "model.json")] {
        let input = tempdir().unwrap();
        let project = input.path().join("project");
        fs::create_dir_all(project.join("Source")).unwrap();
        fs::write(
            project.join("default.project.json"),
            r#"{"name":"ChildOrder","tree":{"$path":"Source"}}"#,
        )
        .unwrap();
        let mut nested = serde_json::json!({"className":"Folder","name":"Nested"});
        if nested_id {
            nested["id"] = "nested-id".into();
        }
        fs::write(
            project.join("Source/init.meta.json"),
            serde_json::to_vec(&serde_json::json!({"children":[{
                "className":"Folder", "name":"Data", "id":"data-id",
                "children":[nested, {"className":"Folder","name":"Twin"},
                    {"className":"Folder","name":"Twin"}]
            }]}))
            .unwrap(),
        )
        .unwrap();
        let mut nested = InstanceBuilder::new("Folder")
            .with_name("Nested")
            .with_property("Attributes", Attributes::new());
        if native_carrier {
            let mut attributes = Attributes::new();
            attributes.insert("Rojo_Id".into(), "nested-id".into());
            nested = nested.with_property("Attributes", attributes);
        }
        let dom = WeakDom::new(
            InstanceBuilder::new("Folder")
                .with_name("ChildOrder")
                .with_property("Attributes", Attributes::new())
                .with_child(
                    InstanceBuilder::new("Folder")
                        .with_name("Data")
                        .with_property("Attributes", Attributes::new())
                        .with_child(nested)
                        .with_child(
                            InstanceBuilder::new("Folder")
                                .with_name("Twin")
                                .with_property("Attributes", Attributes::new()),
                        )
                        .with_child(
                            InstanceBuilder::new("Folder")
                                .with_name("Twin")
                                .with_property("Attributes", Attributes::new()),
                        ),
                )
                .with_child(
                    InstanceBuilder::new("Folder")
                        .with_name("Added")
                        .with_property("Attributes", Attributes::new()),
                ),
        );
        let native = input.path().join("native.rbxm");
        rbx_binary::to_writer(fs::File::create(&native).unwrap(), &dom, &[dom.root_ref()]).unwrap();
        let before = crate::rojo_test::package_sources::files(&project);
        let output = Command::new(ROJO_PATH)
            .env("ROJO_SYNCBACK_DEBUG", format)
            .arg("syncback")
            .arg(&project)
            .arg("--input")
            .arg(&native)
            .arg("--non-interactive")
            .current_dir(get_working_dir_path())
            .output()
            .unwrap();
        if nested_id && !native_carrier {
            if output.status.success()
                || !String::from_utf8_lossy(&output.stderr).contains("nested inline identity")
                || crate::rojo_test::package_sources::files(&project) != before
            {
                failures.push(format!("{extension} did not refuse atomically. {output:?}"));
            }
            continue;
        }
        assert!(output.status.success(), "{extension} {output:?}");
        assert!(project.join(format!("Source/Data.{extension}")).is_file());
        let metadata = if format == "2" {
            project.join("Source/Data.model.json")
        } else {
            project.join("Source/Data.meta.json")
        };
        let id = fs::read(metadata).ok().map(|bytes| {
            serde_json::from_slice::<serde_json::Value>(&bytes).unwrap()["id"].clone()
        });
        if id != Some(serde_json::json!("data-id")) {
            failures.push(format!("{extension} lost root identity, found {id:?}"));
        }
        let rebuilt = input.path().join("rebuilt.rbxm");
        let output = Command::new(ROJO_PATH)
            .arg("build")
            .arg(&project)
            .arg("--output")
            .arg(&rebuilt)
            .current_dir(get_working_dir_path())
            .output()
            .unwrap();
        assert!(output.status.success(), "{extension} {output:?}");
        if native_carrier {
            let rebuilt = rbx_binary::from_reader(fs::File::open(rebuilt).unwrap()).unwrap();
            let nested = rebuilt
                .descendants()
                .find(|instance| instance.name == "Nested")
                .unwrap();
            let Some(rbx_dom_weak::types::Variant::Attributes(attributes)) =
                nested.properties.get(&"Attributes".into())
            else {
                panic!("Missing native identity carrier")
            };
            let id = match attributes.get("Rojo_Id") {
                Some(rbx_dom_weak::types::Variant::String(id)) => Some(id.as_str()),
                Some(rbx_dom_weak::types::Variant::BinaryString(id)) => {
                    std::str::from_utf8(id.as_ref()).ok()
                }
                _ => None,
            };
            assert_eq!(id, Some("nested-id"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn inline_fallback_identity_cli_preserves_root_id() {
    inline_fallback_identity_cli(false, false);
}

#[test]
fn inline_fallback_identity_cli_refuses_nested_id_without_carrier() {
    inline_fallback_identity_cli(true, false);
}

#[test]
fn inline_fallback_identity_cli_allows_nested_native_carrier() {
    inline_fallback_identity_cli(true, true);
}

#[test]
fn child_order_cli_validates_initial_staged_metadata_before_ignore_filter() {
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    let mut failures = Vec::new();
    for class in ["Folder", "ModuleScript", "LocalizationTable"] {
        for (ignore_paths, ignored) in [
            (vec![], false),
            (vec!["Source/init.meta.json"], true),
            (vec!["Source/init.meta.*"], true),
            (vec!["Source/init.meta.*", "!Source/init.meta.json"], false),
            (vec!["!Source/init.meta.json", "Source/init.meta.*"], true),
        ] {
            for default_order in [false, true] {
                let input = tempdir().unwrap();
                let project = input.path().join("project");
                fs::create_dir_all(project.join("Source")).unwrap();
                if class == "ModuleScript" {
                    fs::write(project.join("Source/init.luau"), "return 7").unwrap();
                } else if class == "LocalizationTable" {
                    fs::write(project.join("Source/init.csv"), "Key,Source\n").unwrap();
                }
                fs::write(
                    project.join("default.project.json"),
                    serde_json::to_vec(&serde_json::json!({
                        "name":"ChildOrder", "tree":{"$path":"Source"},
                        "syncbackRules":{"ignorePaths":ignore_paths}
                    }))
                    .unwrap(),
                )
                .unwrap();
                let mut root = InstanceBuilder::new(class).with_name("ChildOrder");
                if class == "ModuleScript" {
                    root = root.with_property("Source", "return 7");
                } else if class == "LocalizationTable" {
                    root = root.with_property("Contents", "[]");
                }
                let names = if default_order {
                    ["Alpha", "Zed"]
                } else {
                    ["Zed", "Alpha"]
                };
                for name in names {
                    root = root.with_child(InstanceBuilder::new("Folder").with_name(name));
                }
                let dom = WeakDom::new(root);
                let native = input.path().join("native.rbxm");
                rbx_binary::to_writer(fs::File::create(&native).unwrap(), &dom, &[dom.root_ref()])
                    .unwrap();
                let before = crate::rojo_test::package_sources::files(&project);
                let output = Command::new(ROJO_PATH)
                    .arg("syncback")
                    .arg(&project)
                    .arg("--input")
                    .arg(&native)
                    .arg("--non-interactive")
                    .current_dir(get_working_dir_path())
                    .output()
                    .unwrap();
                if ignored && !default_order {
                    if output.status.success()
                        || !String::from_utf8_lossy(&output.stderr)
                            .contains("required directory child order metadata")
                        || crate::rojo_test::package_sources::files(&project) != before
                    {
                        failures.push(format!("{class} did not refuse atomically. {output:?}"));
                    }
                    continue;
                }
                assert!(
                    output.status.success(),
                    "{class} {ignored} {default_order} {output:?}"
                );
                if default_order {
                    assert!(!project.join("Source/init.meta.json").exists(), "{class}");
                } else {
                    let metadata: serde_json::Value = serde_json::from_slice(
                        &fs::read(project.join("Source/init.meta.json")).unwrap(),
                    )
                    .unwrap();
                    assert_eq!(
                        metadata["childOrder"],
                        serde_json::json!([{"file":"Zed"},{"file":"Alpha"}])
                    );
                }
                let first = crate::rojo_test::package_sources::files(&project);
                let rebuilt = input.path().join("rebuilt.rbxm");
                let output = Command::new(ROJO_PATH)
                    .arg("build")
                    .arg(&project)
                    .arg("--output")
                    .arg(&rebuilt)
                    .current_dir(get_working_dir_path())
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{class} {output:?}");
                let rebuilt = rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
                let root = rebuilt.get_by_ref(rebuilt.root().children()[0]).unwrap();
                assert_eq!(
                    root.children()
                        .iter()
                        .map(|child| rebuilt.get_by_ref(*child).unwrap().name.as_str())
                        .collect::<Vec<_>>(),
                    names
                );
                let output = Command::new(ROJO_PATH)
                    .arg("syncback")
                    .arg(&project)
                    .arg("--input")
                    .arg(&native)
                    .arg("--non-interactive")
                    .current_dir(get_working_dir_path())
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{class} {output:?}");
                assert_eq!(crate::rojo_test::package_sources::files(&project), first);
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn dual_directory_sidecars_cli_refuses_order_rewrites_atomically() {
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    let mut failures = Vec::new();
    for class in ["Folder", "ModuleScript", "LocalizationTable"] {
        for mounted in [false, true] {
            for patterns in [
                vec![],
                vec!["Source/init.meta.json"],
                vec!["Source/init.meta.jsonc"],
                vec!["Source/init.meta.*"],
                vec!["Source/init.meta.*", "!Source/init.meta.*"],
            ] {
                let temp = tempdir().unwrap();
                let project = temp.path().join("project");
                let source = project.join("Source");
                fs::create_dir_all(&source).unwrap();
                for name in ["Alpha", "Zed"] {
                    fs::write(source.join(format!("{name}.luau")), "return 7").unwrap();
                }
                let initializer = match class {
                    "ModuleScript" => Some(("init.luau", "return 7")),
                    "LocalizationTable" => Some(("init.csv", "Key,Source\n")),
                    _ => None,
                };
                if let Some((name, bytes)) = initializer {
                    fs::write(source.join(name), bytes).unwrap();
                }
                fs::write(source.join("init.meta.json"), "{}").unwrap();
                fs::write(source.join("init.meta.jsonc"),
                    "// The last reader owns the effective order.\n{\"childOrder\":[{\"file\":\"Zed.luau\"},{\"file\":\"Alpha.luau\"}]}")
                    .unwrap();
                let tree = if mounted {
                    serde_json::json!({"$path":"Source"})
                } else {
                    serde_json::json!({"$className":"Folder", "Holder":{"$path":"Source"}})
                };
                fs::write(
                    project.join("default.project.json"),
                    serde_json::to_vec(&serde_json::json!({"name":"Order", "tree":tree,
                        "syncbackRules":{"ignorePaths":patterns}}))
                    .unwrap(),
                )
                .unwrap();
                // Prove normal reader precedence before attempting the rewrite.
                let rebuilt = temp.path().join("rebuilt.rbxm");
                let build = Command::new(ROJO_PATH)
                    .arg("build")
                    .arg(&project)
                    .arg("--output")
                    .arg(&rebuilt)
                    .output()
                    .unwrap();
                assert!(build.status.success(), "{build:?}");
                let decoded = rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
                let root = decoded
                    .descendants()
                    .find(|inst| {
                        inst.class == class && inst.name == if mounted { "Order" } else { "Holder" }
                    })
                    .unwrap();
                assert_eq!(
                    root.children()
                        .iter()
                        .map(|id| decoded.get_by_ref(*id).unwrap().name.as_str())
                        .collect::<Vec<_>>(),
                    ["Zed", "Alpha"]
                );
                let mut holder = InstanceBuilder::new(class)
                    .with_name(if mounted { "Order" } else { "Holder" })
                    .with_property("Archivable", true);
                if class == "ModuleScript" {
                    holder = holder.with_property("Source", "return 7");
                } else if class == "LocalizationTable" {
                    holder = holder.with_property("Contents", "[]");
                }
                for name in ["Alpha", "Zed"] {
                    holder = holder.with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name(name)
                            .with_property("Archivable", true)
                            .with_property("Source", "return 7"),
                    );
                }
                // A permitted unrelated change must not persist before refusal.
                let root = if mounted {
                    holder.with_property("Archivable", false)
                } else {
                    InstanceBuilder::new("Folder")
                        .with_name("Order")
                        .with_property("Archivable", true)
                        .with_child(holder)
                        .with_child(
                            InstanceBuilder::new("Folder")
                                .with_name("Added")
                                .with_property("Archivable", true),
                        )
                };
                let dom = WeakDom::new(root);
                let native = temp.path().join("native.rbxm");
                rbx_binary::to_writer(fs::File::create(&native).unwrap(), &dom, &[dom.root_ref()])
                    .unwrap();
                let before = crate::rojo_test::package_sources::files(&project);
                let output = Command::new(ROJO_PATH)
                    .arg("syncback")
                    .arg(&project)
                    .arg("--input")
                    .arg(&native)
                    .arg("--non-interactive")
                    .output()
                    .unwrap();
                let error = String::from_utf8_lossy(&output.stderr);
                if output.status.success()
                    || !(error.contains("hold this instance's metadata")
                        || error.contains("required directory child order metadata"))
                    || crate::rojo_test::package_sources::files(&project) != before
                {
                    failures.push(format!("{class} mounted {mounted} {patterns:?} did not refuse atomically. {output:?}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn physical_directory_fallback_identity_cli_checks_all_surviving_descendants() {
    use rbx_dom_weak::{types::Attributes, InstanceBuilder, WeakDom};

    let mut failures = Vec::new();
    for (format, extension) in [("0", "rbxm"), ("1", "rbxmx"), ("2", "model.json")] {
        for physical in [false, true] {
            for direct_id in [false, true] {
                for (survives, carrier, authored_id) in [
                    (true, false, true),
                    (true, true, true),
                    (false, false, true),
                    (true, false, false),
                ] {
                    let temp = tempdir().unwrap();
                    let project = temp.path().join("project");
                    let holder = project.join("Source/Holder");
                    fs::create_dir_all(&holder).unwrap();
                    fs::write(project.join("default.project.json"), r#"{"name":"Identity","tree":{"$path":"Source"},"syncbackRules":{"instancesAsDirectories":false}}"#).unwrap();
                    let mut nested = serde_json::json!({"className":"Folder","name":"Nested",
                    "children":[{"className":"Folder","name":"Leaf"}]});
                    if authored_id {
                        if direct_id {
                            nested["id"] = "nested-id".into();
                        } else {
                            nested["children"][0]["id"] = "leaf-id".into();
                        }
                    }
                    let twins = serde_json::json!([
                        {"className":"Folder","name":"Twin"},
                        {"className":"Folder","name":"Twin"},
                    ]);
                    let mut metadata = serde_json::json!({"id":"holder-id", "children":twins});
                    if physical {
                        fs::create_dir(holder.join("Nested")).unwrap();
                        let mut physical_metadata =
                            serde_json::json!({"children":nested["children"]});
                        if authored_id && direct_id {
                            physical_metadata["id"] = "nested-id".into();
                        }
                        fs::write(
                            holder.join("Nested/init.meta.json"),
                            serde_json::to_vec(&physical_metadata).unwrap(),
                        )
                        .unwrap();
                    } else {
                        metadata["children"]
                            .as_array_mut()
                            .unwrap()
                            .insert(0, nested);
                    }
                    fs::write(
                        holder.join("init.meta.json"),
                        serde_json::to_vec(&metadata).unwrap(),
                    )
                    .unwrap();
                    let mut changed = InstanceBuilder::new("Folder")
                        .with_name("Holder")
                        .with_property("Archivable", false)
                        .with_property("Attributes", Attributes::new());
                    if survives {
                        let mut leaf = InstanceBuilder::new("Folder")
                            .with_name("Leaf")
                            .with_property("Archivable", true)
                            .with_property("Attributes", Attributes::new());
                        if carrier {
                            let mut attributes = Attributes::new();
                            attributes.insert("Rojo_Id".into(), "leaf-id".into());
                            leaf = leaf.with_property("Attributes", attributes);
                        }
                        let mut nested = InstanceBuilder::new("Folder")
                            .with_name("Nested")
                            .with_property("Archivable", true)
                            .with_property("Attributes", Attributes::new())
                            .with_child(leaf);
                        if carrier {
                            let mut attributes = Attributes::new();
                            attributes.insert("Rojo_Id".into(), "nested-id".into());
                            nested = nested.with_property("Attributes", attributes);
                        }
                        changed = changed.with_child(nested);
                    }
                    changed = changed
                        .with_child(
                            InstanceBuilder::new("Folder")
                                .with_name("Twin")
                                .with_property("Archivable", true)
                                .with_property("Attributes", Attributes::new()),
                        )
                        .with_child(
                            InstanceBuilder::new("Folder")
                                .with_name("Twin")
                                .with_property("Archivable", true)
                                .with_property("Attributes", Attributes::new()),
                        );
                    let dom = WeakDom::new(
                        InstanceBuilder::new("Folder")
                            .with_name("Identity")
                            .with_property("Archivable", true)
                            .with_property("Attributes", Attributes::new())
                            .with_child(changed)
                            .with_child(
                                InstanceBuilder::new("Folder")
                                    .with_name("Added")
                                    .with_property("Archivable", true)
                                    .with_property("Attributes", Attributes::new()),
                            ),
                    );
                    let native = temp.path().join("native.rbxm");
                    rbx_binary::to_writer(
                        fs::File::create(&native).unwrap(),
                        &dom,
                        &[dom.root_ref()],
                    )
                    .unwrap();
                    let before = crate::rojo_test::package_sources::files(&project);
                    let output = Command::new(ROJO_PATH)
                        .env("ROJO_SYNCBACK_DEBUG", format)
                        .arg("syncback")
                        .arg(&project)
                        .arg("--input")
                        .arg(&native)
                        .arg("--non-interactive")
                        .output()
                        .unwrap();
                    let label = format!("{extension} physical {physical} direct {direct_id} survives {survives} carrier {carrier} authored {authored_id}");
                    if survives && authored_id && !carrier {
                        if output.status.success()
                            || !String::from_utf8_lossy(&output.stderr)
                                .contains("nested inline identity")
                            || crate::rojo_test::package_sources::files(&project) != before
                        {
                            failures.push(format!("{label} did not refuse atomically. {output:?}"));
                        }
                        continue;
                    }
                    assert!(output.status.success(), "{label} {output:?}");
                    assert!(
                        project.join(format!("Source/Holder.{extension}")).is_file(),
                        "{label}"
                    );
                    let metadata = project.join(if format == "2" {
                        "Source/Holder.model.json"
                    } else {
                        "Source/Holder.meta.json"
                    });
                    let metadata: serde_json::Value =
                        serde_json::from_slice(&fs::read(metadata).unwrap()).unwrap();
                    assert_eq!(metadata["id"], "holder-id", "{label}");
                    let rebuilt = temp.path().join("rebuilt.rbxm");
                    let build = Command::new(ROJO_PATH)
                        .arg("build")
                        .arg(&project)
                        .arg("--output")
                        .arg(&rebuilt)
                        .output()
                        .unwrap();
                    assert!(build.status.success(), "{label} {build:?}");
                    let decoded =
                        rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
                    assert_eq!(
                        decoded.descendants().any(|inst| inst.name == "Leaf"),
                        survives,
                        "{label}"
                    );
                    if carrier {
                        for (name, expected) in [("Nested", "nested-id"), ("Leaf", "leaf-id")] {
                            let instance = decoded
                                .descendants()
                                .find(|inst| inst.name == name)
                                .unwrap();
                            let Some(rbx_dom_weak::types::Variant::Attributes(attributes)) =
                                instance.properties.get(&"Attributes".into())
                            else {
                                panic!("{label}")
                            };
                            let id = match attributes.get("Rojo_Id") {
                                Some(rbx_dom_weak::types::Variant::String(id)) => Some(id.as_str()),
                                Some(rbx_dom_weak::types::Variant::BinaryString(id)) => {
                                    std::str::from_utf8(id.as_ref()).ok()
                                }
                                _ => None,
                            };
                            assert_eq!(id, Some(expected), "{label} {name}");
                        }
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn int64_cli_export_build_reexport_preserves_exact_values() {
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    let mut failures = Vec::new();
    let values = [
        42,
        (1_i64 << 53) - 1,
        1_i64 << 53,
        (1_i64 << 53) + 1,
        -(1_i64 << 53) + 1,
        -(1_i64 << 53),
        -(1_i64 << 53) - 1,
        i64::MIN,
        i64::MAX,
    ];
    for layout in ["model", "directory", "inline", "project"] {
        let temp = tempdir().unwrap();
        let project = temp.path().join("project");
        fs::create_dir_all(project.join("Source")).unwrap();
        let mut tree = serde_json::json!({"$path":"Source"});
        for (index, _) in values.iter().enumerate() {
            let name = format!("Value{index}");
            match layout {
                "model" => fs::write(
                    project.join(format!("Source/{name}.model.json")),
                    r#"{"className":"IntValue"}"#,
                )
                .unwrap(),
                "directory" => {
                    fs::create_dir(project.join(format!("Source/{name}"))).unwrap();
                    fs::write(
                        project.join(format!("Source/{name}/init.meta.json")),
                        r#"{"className":"IntValue"}"#,
                    )
                    .unwrap();
                }
                "project" => {
                    tree[&name] =
                        serde_json::json!({"$className":"IntValue","$properties":{"Value":0}})
                }
                _ => {}
            }
        }
        if layout == "inline" {
            fs::create_dir(project.join("Source/Holder")).unwrap();
            fs::write(project.join("Source/Holder/init.meta.json"), serde_json::to_vec(&serde_json::json!({
                "children": values.iter().enumerate().map(|(index, _)| serde_json::json!({"className":"IntValue","name":format!("Value{index}")})).collect::<Vec<_>>()
            })).unwrap()).unwrap();
        }
        fs::write(project.join("default.project.json"), serde_json::to_vec(&serde_json::json!({
            "name":"Integers", "tree":tree, "syncbackRules":{"instancesAsDirectories":layout != "model"}
        })).unwrap()).unwrap();
        let mut root = InstanceBuilder::new("Folder").with_name(if layout == "inline" {
            "Holder"
        } else {
            "Integers"
        });
        if layout == "directory" {
            fs::write(project.join("Source/Keep.luau"), "return 7").unwrap();
            root = root.with_child(
                InstanceBuilder::new("ModuleScript")
                    .with_name("Keep")
                    .with_property("Source", "return 7"),
            );
        }
        for (index, value) in values.iter().enumerate() {
            root = root.with_child(
                InstanceBuilder::new("IntValue")
                    .with_name(format!("Value{index}"))
                    .with_property("Value", *value),
            );
        }
        if layout == "inline" {
            root = InstanceBuilder::new("Folder")
                .with_name("Integers")
                .with_child(root);
        }
        let dom = WeakDom::new(root);
        let native = temp.path().join("native.rbxm");
        rbx_binary::to_writer(fs::File::create(&native).unwrap(), &dom, &[dom.root_ref()]).unwrap();
        let export = |input: &Path| {
            Command::new(ROJO_PATH)
                .arg("syncback")
                .arg(&project)
                .arg("--input")
                .arg(input)
                .arg("--non-interactive")
                .output()
                .unwrap()
        };
        let output = export(&native);
        assert!(output.status.success(), "{layout} {output:?}");
        let first = crate::rojo_test::package_sources::files(&project);
        for (index, value) in values.iter().enumerate() {
            let path = match layout {
                "model" => format!("Source/Value{index}.model.json"),
                "directory" => format!("Source/Value{index}/init.meta.json"),
                "inline" => "Source/Holder/init.meta.json".into(),
                "project" => "default.project.json".into(),
                _ => unreachable!(),
            };
            let metadata: serde_json::Value = serde_json::from_slice(&first[&path]).unwrap();
            let actual = match layout {
                "inline" => metadata["children"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|child| child["name"] == format!("Value{index}"))
                    .unwrap()["properties"]["Value"]
                    .clone(),
                "project" => {
                    metadata["tree"][format!("Value{index}")]["$properties"]["Value"].clone()
                }
                _ => metadata["properties"]["Value"].clone(),
            };
            let expected = if (-((1_i64 << 53) - 1)..=((1_i64 << 53) - 1)).contains(value) {
                (*value).into()
            } else {
                serde_json::json!({"Int64":value})
            };
            assert_eq!(actual, expected, "{layout} {value}");
        }
        let rebuilt = temp.path().join("rebuilt.rbxm");
        let output = Command::new(ROJO_PATH)
            .arg("build")
            .arg(&project)
            .arg("--output")
            .arg(&rebuilt)
            .output()
            .unwrap();
        if !output.status.success() {
            failures.push(format!("{layout} could not rebuild. {output:?}"));
            continue;
        }
        let decoded = rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
        for (index, value) in values.iter().enumerate() {
            let name = format!("Value{index}");
            let instance = decoded
                .descendants()
                .find(|inst| inst.name == name)
                .unwrap();
            if instance.properties.get(&"Value".into())
                != Some(&rbx_dom_weak::types::Variant::Int64(*value))
            {
                failures.push(format!(
                    "{layout} {name} lost {value}, found {:?}",
                    instance.properties
                ));
            }
        }
        let output = export(&rebuilt);
        assert!(output.status.success(), "{layout} {output:?}");
        assert_eq!(
            crate::rojo_test::package_sources::files(&project),
            first,
            "{layout}"
        );
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn int64_cli_unsafe_untagged_inputs_refuse_and_tagged_inputs_build_exactly() {
    let values = [
        1_i64 << 53,
        (1_i64 << 53) + 1,
        -(1_i64 << 53),
        -(1_i64 << 53) - 1,
        i64::MIN,
        i64::MAX,
    ];
    for layout in ["model", "directory", "inline", "project"] {
        for value in values {
            for tagged in [false, true] {
                let temp = tempdir().unwrap();
                let project = temp.path().join("project");
                fs::create_dir_all(project.join("Source")).unwrap();
                let value_json = if tagged {
                    serde_json::json!({"Int64":value})
                } else {
                    value.into()
                };
                let mut tree = serde_json::json!({"$path":"Source"});
                let instance =
                    serde_json::json!({"className":"IntValue", "properties":{"Value":value_json}});
                match layout {
                    "model" => fs::write(
                        project.join("Source/Value.model.json"),
                        serde_json::to_vec(&instance).unwrap(),
                    )
                    .unwrap(),
                    "directory" => {
                        fs::create_dir(project.join("Source/Value")).unwrap();
                        fs::write(
                            project.join("Source/Value/init.meta.jsonc"),
                            format!("// Exact integer.\n{instance}"),
                        )
                        .unwrap();
                    }
                    "inline" => {
                        let mut instance = instance;
                        instance["name"] = "Value".into();
                        fs::write(
                            project.join("Source/init.meta.jsonc"),
                            serde_json::to_vec(&serde_json::json!({"children":[instance]}))
                                .unwrap(),
                        )
                        .unwrap();
                    }
                    "project" => {
                        tree["Value"] = serde_json::json!({"$className":"IntValue","$properties":{"Value":value_json}})
                    }
                    _ => unreachable!(),
                }
                fs::write(
                    project.join("default.project.json"),
                    serde_json::to_vec(&serde_json::json!({"name":"Integers","tree":tree}))
                        .unwrap(),
                )
                .unwrap();
                let rebuilt = temp.path().join("rebuilt.rbxm");
                let output = Command::new(ROJO_PATH)
                    .arg("build")
                    .arg(&project)
                    .arg("--output")
                    .arg(&rebuilt)
                    .output()
                    .unwrap();
                assert_eq!(
                    output.status.success(),
                    tagged,
                    "{layout} {value} tagged {tagged} {output:?}"
                );
                if tagged {
                    let decoded =
                        rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
                    let instance = decoded
                        .descendants()
                        .find(|instance| instance.name == "Value")
                        .unwrap();
                    assert_eq!(
                        instance.properties.get(&"Value".into()),
                        Some(&rbx_dom_weak::types::Variant::Int64(value))
                    );
                } else {
                    assert!(
                        String::from_utf8_lossy(&output.stderr).contains("Use a tagged Int64"),
                        "{output:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn child_order_cli_excluded_retained_override_must_match_requested_effective_order() {
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    let mut failures = Vec::new();
    for class in ["Folder", "ModuleScript", "LocalizationTable"] {
        for extension in ["json", "jsonc"] {
            for (patterns, excluded) in [
                (vec![], false),
                (vec!["Source/init.meta.*"], true),
                (vec!["Source/init.meta.*", "!Source/init.meta.*"], false),
                (vec!["!Source/init.meta.*", "Source/init.meta.*"], true),
            ] {
                for (selectors, names, necessary) in [
                    (vec!["Zed.luau", "Alpha.luau"], vec!["Alpha", "Zed"], true),
                    (vec!["Alpha.luau", "Zed.luau"], vec!["Alpha", "Zed"], false),
                    (vec!["Zed.luau", "Alpha.luau"], vec!["Zed", "Alpha"], false),
                    (vec!["Gone.luau", "Alpha.luau"], vec!["Alpha", "Zed"], false),
                    (vec!["Gone.luau", "Zed.luau"], vec!["Alpha", "Zed"], true),
                    (vec!["Zed.luau", "Alpha.luau"], vec!["Alpha"], false),
                    (vec!["Alpha.luau"], vec!["Alpha", "Middle", "Zed"], false),
                    (vec!["Zed.luau"], vec!["Alpha", "Middle", "Zed"], true),
                ] {
                    let temp = tempdir().unwrap();
                    let project = temp.path().join("project");
                    let source = project.join("Source");
                    fs::create_dir_all(&source).unwrap();
                    for name in ["Alpha", "Zed"] {
                        fs::write(source.join(format!("{name}.luau")), "return 7").unwrap();
                    }
                    if class == "ModuleScript" {
                        fs::write(source.join("init.luau"), "return 7").unwrap();
                    } else if class == "LocalizationTable" {
                        fs::write(source.join("init.csv"), "Key,Source\n").unwrap();
                    }
                    let sidecar = source.join(format!("init.meta.{extension}"));
                    let metadata = serde_json::json!({
                        "properties":{"Archivable":true},
                        "childOrder": selectors.iter().map(|file| serde_json::json!({"file":file})).collect::<Vec<_>>()
                    });
                    let original = format!(
                        "{}{}",
                        if extension == "jsonc" {
                            "// Retained ordering.\n"
                        } else {
                            ""
                        },
                        metadata
                    );
                    fs::write(&sidecar, &original).unwrap();
                    fs::write(
                        project.join("default.project.json"),
                        serde_json::to_vec(&serde_json::json!({
                            "name":"Order", "tree":{"$path":"Source"},
                            "syncbackRules":{"ignorePaths":patterns}
                        }))
                        .unwrap(),
                    )
                    .unwrap();
                    let mut root = InstanceBuilder::new(class)
                        .with_name("Order")
                        .with_property("Archivable", false);
                    if class == "ModuleScript" {
                        root = root.with_property("Source", "return 7");
                    } else if class == "LocalizationTable" {
                        root = root.with_property("Contents", "[]");
                    }
                    for name in &names {
                        root = root.with_child(
                            InstanceBuilder::new("ModuleScript")
                                .with_name(*name)
                                .with_property("Archivable", true)
                                .with_property("Source", "return 7"),
                        );
                    }
                    let dom = WeakDom::new(root);
                    let native = temp.path().join("native.rbxm");
                    rbx_binary::to_writer(
                        fs::File::create(&native).unwrap(),
                        &dom,
                        &[dom.root_ref()],
                    )
                    .unwrap();
                    let before = crate::rojo_test::package_sources::files(&project);
                    let output = Command::new(ROJO_PATH)
                        .arg("syncback")
                        .arg(&project)
                        .arg("--input")
                        .arg(&native)
                        .arg("--non-interactive")
                        .current_dir(get_working_dir_path())
                        .output()
                        .unwrap();
                    let label = format!("{class} {extension} {patterns:?} {selectors:?} {names:?}");
                    if excluded && necessary {
                        if output.status.success()
                            || !String::from_utf8_lossy(&output.stderr)
                                .contains("required directory child order metadata")
                            || crate::rojo_test::package_sources::files(&project) != before
                        {
                            failures
                                .push(format!("{label} did not refuse without writes. {output:?}"));
                        }
                        continue;
                    }
                    if !output.status.success() {
                        failures.push(format!("{label} unexpectedly refused. {output:?}"));
                        continue;
                    }
                    if excluded {
                        assert_eq!(fs::read_to_string(&sidecar).unwrap(), original, "{label}");
                    }
                    let rebuilt = temp.path().join("rebuilt.rbxm");
                    let output = Command::new(ROJO_PATH)
                        .arg("build")
                        .arg(&project)
                        .arg("--output")
                        .arg(&rebuilt)
                        .current_dir(get_working_dir_path())
                        .output()
                        .unwrap();
                    assert!(output.status.success(), "{label} {output:?}");
                    let decoded =
                        rbx_binary::from_reader(fs::File::open(rebuilt).unwrap()).unwrap();
                    let root = decoded.get_by_ref(decoded.root().children()[0]).unwrap();
                    assert_eq!(
                        root.children()
                            .iter()
                            .map(|id| decoded.get_by_ref(*id).unwrap().name.as_str())
                            .collect::<Vec<_>>(),
                        names,
                        "{label}"
                    );
                    assert_eq!(
                        root.properties.get(&rbx_dom_weak::ustr("Archivable")),
                        Some(&rbx_dom_weak::types::Variant::Bool(false)),
                        "{label}"
                    );
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn native_model_cross_file_references_cli_roundtrip_and_explicit_clears() {
    use rbx_dom_weak::{
        types::{Attributes, Ref, Variant},
        ustr, InstanceBuilder, WeakDom,
    };

    let mut failures = Vec::new();
    for format in ["rbxm", "rbxmx"] {
        for binary in [false, true] {
            let temp = tempdir().unwrap();
            let project = temp.path().join("project");
            let source = project.join("Source");
            fs::create_dir_all(&source).unwrap();
            let project_path = project.join("default.project.json");
            let mut definition = serde_json::json!({"name":"Links", "tree":{"$path":"Source",
                "$properties":{"Attributes":Variant::Attributes(Attributes::new())}}});
            fs::write(&project_path, serde_json::to_vec(&definition).unwrap()).unwrap();
            let attrs = |entries: &[(&str, &str)]| {
                let mut attributes = Attributes::new();
                for (key, value) in entries {
                    attributes.insert(
                        (*key).into(),
                        if binary {
                            Variant::BinaryString(value.as_bytes().to_vec().into())
                        } else {
                            Variant::String((*value).into())
                        },
                    );
                }
                attributes
            };
            let mut dom = WeakDom::new(
                InstanceBuilder::new("Folder")
                    .with_name("Links")
                    .with_property("Attributes", Attributes::new()),
            );
            let target = dom.insert(
                dom.root_ref(),
                InstanceBuilder::new("Folder")
                    .with_name("Target")
                    .with_property("Attributes", attrs(&[("Rojo_Id", "target")])),
            );
            let link = dom.insert(
                dom.root_ref(),
                InstanceBuilder::new("ObjectValue")
                    .with_name("Link")
                    .with_property("Value", target)
                    .with_property(
                        "Attributes",
                        attrs(&[("Rojo_Id", "link"), ("Rojo_Target_Value", "target")]),
                    ),
            );
            let peer = dom.insert(
                dom.root_ref(),
                InstanceBuilder::new("ObjectValue")
                    .with_name("Peer")
                    .with_property("Value", link)
                    .with_property(
                        "Attributes",
                        attrs(&[("Rojo_Id", "peer"), ("Rojo_Target_Value", "link")]),
                    ),
            );
            let container = dom.insert(
                dom.root_ref(),
                InstanceBuilder::new("Folder")
                    .with_name("Container")
                    .with_property("Attributes", Attributes::new()),
            );
            dom.insert(
                container,
                InstanceBuilder::new("ObjectValue")
                    .with_name("Nested")
                    .with_property("Value", peer)
                    .with_property("Attributes", attrs(&[("Rojo_Target_Value", "peer")])),
            );
            for id in [target, link, peer, container] {
                let name = &dom.get_by_ref(id).unwrap().name;
                let file = fs::File::create(source.join(format!("{name}.{format}"))).unwrap();
                if format == "rbxm" {
                    rbx_binary::to_writer(file, &dom, &[id]).unwrap();
                } else {
                    rbx_xml::to_writer_default(file, &dom, &[id]).unwrap();
                }
            }
            let rebuilt = temp.path().join("rebuilt.rbxm");
            let build = |cleared: bool| {
                let output = Command::new(ROJO_PATH)
                    .arg("build")
                    .arg(&project)
                    .arg("--output")
                    .arg(&rebuilt)
                    .current_dir(get_working_dir_path())
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{format} {binary} {output:?}");
                let decoded = rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
                let find = |name| {
                    decoded
                        .descendants()
                        .find(|instance| instance.name == name)
                        .unwrap()
                };
                let mut failures = Vec::new();
                for (owner, target) in [("Link", "Target"), ("Peer", "Link"), ("Nested", "Peer")] {
                    let expected = Variant::Ref(if cleared && owner == "Link" {
                        Ref::none()
                    } else {
                        find(target).referent()
                    });
                    if find(owner).properties.get(&ustr("Value")) != Some(&expected) {
                        failures.push(format!(
                            "{format} binary {binary} {owner} cleared {cleared} lost its reference"
                        ));
                    }
                }
                failures
            };
            let initial = build(false);
            if !initial.is_empty() {
                failures.extend(initial);
                continue;
            }
            let export = || {
                let output = Command::new(ROJO_PATH)
                    .arg("syncback")
                    .arg(&project)
                    .arg("--input")
                    .arg(&rebuilt)
                    .arg("--non-interactive")
                    .current_dir(get_working_dir_path())
                    .output()
                    .unwrap();
                assert!(output.status.success(), "{format} {binary} {output:?}");
            };
            export();
            let first = crate::rojo_test::package_sources::files(&project);
            assert!(build(false).is_empty());
            export();
            assert_eq!(
                crate::rojo_test::package_sources::files(&project),
                first,
                "{format} {binary}"
            );
            let authored = serde_json::json!({
                "className":"ObjectValue", "name":"MetadataInline",
                "properties":{"Value":Variant::Ref(Ref::none())},
                "attributes":{"Rojo_Target_Value":"target"}
            });
            fs::write(
                source.join("Authored.model.json"),
                serde_json::to_vec(&authored).unwrap(),
            )
            .unwrap();
            fs::write(
                source.join("init.meta.json"),
                serde_json::to_vec(&serde_json::json!({"children":[authored]})).unwrap(),
            )
            .unwrap();
            definition["tree"]["ProjectInline"] = serde_json::json!({
                "$className":"ObjectValue", "$properties":{"Value":Variant::Ref(Ref::none())},
                "$attributes":{"Rojo_Target_Value":"target"}
            });
            fs::write(&project_path, serde_json::to_vec(&definition).unwrap()).unwrap();
            assert!(build(false).is_empty());
            let decoded = rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
            for name in ["Authored", "MetadataInline", "ProjectInline"] {
                let owner = decoded
                    .descendants()
                    .find(|instance| instance.name == name)
                    .unwrap();
                assert_eq!(
                    owner.properties.get(&ustr("Value")),
                    Some(&Variant::Ref(Ref::none())),
                    "{format} {binary} {name}"
                );
            }
            for sidecar in [true, false] {
                if !sidecar {
                    fs::rename(
                        source.join(format!("Link.{format}")),
                        project.join(format!("MountedLink.{format}")),
                    )
                    .unwrap();
                }
                for clear in [true, false, true] {
                    let metadata = source.join("Link.meta.json");
                    if sidecar {
                        let value = if clear {
                            serde_json::json!({"properties":{"Value":Variant::Ref(Ref::none())}})
                        } else {
                            serde_json::json!({})
                        };
                        fs::write(&metadata, serde_json::to_vec(&value).unwrap()).unwrap();
                    } else {
                        if metadata.exists() {
                            fs::remove_file(&metadata).unwrap();
                        }
                        definition["tree"]["Link"] = if clear {
                            serde_json::json!({"$path":format!("MountedLink.{format}"), "$properties":{"Value":Variant::Ref(Ref::none())}})
                        } else {
                            serde_json::json!({"$path":format!("MountedLink.{format}")})
                        };
                        fs::write(&project_path, serde_json::to_vec(&definition).unwrap()).unwrap();
                    }
                    assert!(
                        build(clear).is_empty(),
                        "{format} {binary} {sidecar} {clear}"
                    );
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn child_order_cli_retains_unchanged_nested_project_discovery_entries() {
    use rbx_dom_weak::{InstanceBuilder, WeakDom};

    for (extension, directories) in ["json", "jsonc"]
        .into_iter()
        .flat_map(|extension| [false, true].map(move |directories| (extension, directories)))
    {
        for layout in ["inline", "redirected", "direct", "direct-redirected"] {
            let input = tempdir().unwrap();
            let project = input.path().join("project");
            fs::create_dir_all(project.join("Source/Zed")).unwrap();
            fs::write(project.join("Source/Alpha.luau"), "return 7").unwrap();
            let (entry, tree) = match layout {
                "inline" => (
                    format!("Source/Zed/default.project.{extension}"),
                    serde_json::json!({"$className":"Folder", "Kept":{"$className":"StringValue", "$properties":{"Value":"unchanged"}}}),
                ),
                "redirected" | "direct-redirected" => {
                    fs::create_dir_all(project.join("Payload")).unwrap();
                    fs::write(
                        project.join("Payload/Kept.model.json"),
                        r#"{"className":"StringValue","properties":{"Value":"unchanged"}}"#,
                    )
                    .unwrap();
                    if layout == "direct-redirected" {
                        (
                            format!("Source/Other.project.{extension}"),
                            serde_json::json!({"$path":"../Payload"}),
                        )
                    } else {
                        (
                            format!("Source/Zed/default.project.{extension}"),
                            serde_json::json!({"$path":"../../Payload"}),
                        )
                    }
                }
                _ => (
                    format!("Source/Other.project.{extension}"),
                    serde_json::json!({"$className":"Folder", "Kept":{"$className":"StringValue", "$properties":{"Value":"unchanged"}}}),
                ),
            };
            let nested =
                serde_json::to_vec(&serde_json::json!({"name":"RenamedProject", "tree":tree}))
                    .unwrap();
            fs::write(project.join(&entry), &nested).unwrap();
            fs::write(
                project.join("default.project.json"),
                serde_json::to_vec(&serde_json::json!({
                    "name":"ChildOrder", "tree":{"$path":"Source"},
                    "syncbackRules":{"instancesAsDirectories":directories}
                }))
                .unwrap(),
            )
            .unwrap();
            let dom = WeakDom::new(
                InstanceBuilder::new("Folder")
                    .with_name("ChildOrder")
                    .with_child(
                        InstanceBuilder::new("Folder")
                            .with_name("RenamedProject")
                            .with_child(
                                InstanceBuilder::new("StringValue")
                                    .with_name("Kept")
                                    .with_property("Value", "unchanged"),
                            ),
                    )
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name("Alpha")
                            .with_property("Source", "return 7"),
                    ),
            );
            let native = input.path().join("native.rbxm");
            rbx_binary::to_writer(fs::File::create(&native).unwrap(), &dom, &[dom.root_ref()])
                .unwrap();
            let before = crate::rojo_test::package_sources::files(&project);
            let export = |native: &Path| {
                let output = Command::new(ROJO_PATH)
                    .arg("syncback")
                    .arg(&project)
                    .arg("--input")
                    .arg(native)
                    .arg("--non-interactive")
                    .current_dir(get_working_dir_path())
                    .output()
                    .unwrap();
                assert!(
                    output.status.success(),
                    "{layout} {extension} {}",
                    String::from_utf8_lossy(&output.stderr)
                );
            };
            export(&native);
            let metadata: serde_json::Value =
                serde_json::from_slice(&fs::read(project.join("Source/init.meta.json")).unwrap())
                    .unwrap();
            let selector = if layout.starts_with("direct") {
                format!("Other.project.{extension}")
            } else {
                "Zed".to_owned()
            };
            assert_eq!(
                metadata["childOrder"],
                serde_json::json!([{"file":selector}, {"file":"Alpha.luau"}]),
                "{layout} {extension}"
            );
            assert_eq!(fs::read(project.join(&entry)).unwrap(), nested);
            let first = crate::rojo_test::package_sources::files(&project);
            let mut unchanged = first.clone();
            unchanged.remove("Source/init.meta.json");
            assert_eq!(
                unchanged, before,
                "Only ordering metadata should change for {layout} {extension}"
            );
            let rebuilt = input.path().join("rebuilt.rbxm");
            let output = Command::new(ROJO_PATH)
                .arg("build")
                .arg(&project)
                .arg("--output")
                .arg(&rebuilt)
                .current_dir(get_working_dir_path())
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let decoded = rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
            let root = decoded.get_by_ref(decoded.root().children()[0]).unwrap();
            assert_eq!(
                root.children()
                    .iter()
                    .map(|id| decoded.get_by_ref(*id).unwrap().name.as_str())
                    .collect::<Vec<_>>(),
                ["RenamedProject", "Alpha"]
            );
            export(&native);
            export(&rebuilt);
            assert_eq!(crate::rojo_test::package_sources::files(&project), first);
        }
    }
}

#[test]
fn child_order_cli_build_rejects_invalid_metadata() {
    let input = tempdir().unwrap();
    let source = input.path().join("Source");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("Twin.luau"), "return 1").unwrap();
    fs::write(
        input.path().join("default.project.json"),
        r#"{"name":"ChildOrder","tree":{"$path":"Source"}}"#,
    )
    .unwrap();
    for order in [
        serde_json::json!([{"file":"../Twin.luau"}]),
        serde_json::json!([{"inline":-1}]),
        serde_json::json!([{"file":"Twin.luau", "inline":0}]),
        serde_json::json!([{"file":"Twin.luau"}, {"file":"Twin.luau"}]),
    ] {
        fs::write(
            source.join("init.meta.json"),
            serde_json::to_vec(&serde_json::json!({"childOrder":order})).unwrap(),
        )
        .unwrap();
        let output_path = input.path().join("invalid.rbxm");
        let output = Command::new(ROJO_PATH)
            .arg("build")
            .arg(input.path())
            .arg("--output")
            .arg(&output_path)
            .current_dir(get_working_dir_path())
            .output()
            .unwrap();
        assert!(
            !output.status.success(),
            "Accepted invalid child order {order}"
        );
        assert!(!output_path.exists());
        assert!(String::from_utf8_lossy(&output.stderr).contains("init.meta.json"));
    }
}

#[test]
fn binary_build_preserves_near_axis_cframes_and_attributes() {
    use rbx_dom_weak::types::{Attributes, CFrame, Matrix3, Variant, Vector3};

    let input = tempdir().unwrap();
    let mut orientation = Matrix3::identity();
    orientation.x.x = f32::from_bits(1.0_f32.to_bits() - 19);
    orientation.z.z = f32::from_bits(1.0_f32.to_bits() - 19);
    let frame = CFrame::new(Vector3::new(0.0, -0.000_000_958_72, 0.0), orientation);
    let mut attributes = Attributes::new();
    attributes.insert("Transform".into(), Variant::CFrame(frame));
    let project = serde_json::json!({
        "name": "NativePrecision",
        "tree": {
            "$className": "DataModel",
            "Workspace": {
                "$className": "Workspace",
                "Model": {
                    "$className": "Model",
                    "$properties": {
                        "WorldPivotData": Variant::OptionalCFrame(Some(frame))
                    },
                    "Part": {
                        "$className": "Part",
                        "$properties": {
                            "Attributes": Variant::Attributes(attributes.clone()),
                            "CFrame": Variant::CFrame(frame)
                        }
                    }
                }
            }
        }
    });
    fs::write(
        input.path().join("default.project.json"),
        serde_json::to_vec(&project).unwrap(),
    )
    .unwrap();
    let output_path = input.path().join("output.rbxl");
    let output = Command::new(ROJO_PATH)
        .arg("build")
        .arg(input.path())
        .arg("--output")
        .arg(&output_path)
        .current_dir(get_working_dir_path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let dom = rbx_binary::from_reader(fs::File::open(output_path).unwrap()).unwrap();
    let part = dom
        .descendants()
        .find(|instance| instance.name == "Part")
        .unwrap();
    let model = dom
        .descendants()
        .find(|instance| instance.name == "Model")
        .unwrap();
    assert_eq!(
        part.properties.get(&"CFrame".into()),
        Some(&Variant::CFrame(frame))
    );
    assert_eq!(
        part.properties.get(&"Attributes".into()),
        Some(&Variant::Attributes(attributes))
    );
    assert_eq!(
        model.properties.get(&"WorldPivotData".into()),
        Some(&Variant::OptionalCFrame(Some(frame)))
    );
}

#[test]
fn binary_rotation_encoding_keeps_canonical_and_near_axis_values_distinct() {
    use rbx_dom_weak::{
        types::{CFrame, Matrix3, Variant, Vector3},
        InstanceBuilder, WeakDom,
    };

    let axes = [
        Vector3::new(1.0, 0.0, 0.0),
        Vector3::new(0.0, 1.0, 0.0),
        Vector3::new(0.0, 0.0, 1.0),
        Vector3::new(-1.0, 0.0, 0.0),
        Vector3::new(0.0, -1.0, 0.0),
        Vector3::new(0.0, 0.0, -1.0),
    ];
    let mut canonical_count = 0;
    for x in axes {
        for y in axes {
            if x.x * y.x + x.y * y.y + x.z * y.z != 0.0 {
                continue;
            }
            let z = Vector3::new(
                x.y * y.z - x.z * y.y,
                x.z * y.x - x.x * y.z,
                x.x * y.y - x.y * y.x,
            );
            let canonical = Matrix3::new(x, y, z);
            assert!(canonical.to_basic_rotation_id().is_some());
            canonical_count += 1;
            for scale in [1.0, f32::from_bits(1.0_f32.to_bits() - 1), 0.99999887, 0.5] {
                let matrix =
                    Matrix3::new(Vector3::new(x.x * scale, x.y * scale, x.z * scale), y, z);
                assert_eq!(matrix.to_basic_rotation_id().is_some(), scale == 1.0);
                let frame = CFrame::new(Vector3::new(1.0, 2.0, 3.0), matrix);
                let dom = WeakDom::new(InstanceBuilder::new("DataModel").with_child(
                    InstanceBuilder::new("Part").with_property("CFrame", Variant::CFrame(frame)),
                ));
                let mut bytes = Vec::new();
                rbx_binary::to_writer(&mut bytes, &dom, dom.root().children()).unwrap();
                let decoded = rbx_binary::from_reader(bytes.as_slice()).unwrap();
                let part = decoded.get_by_ref(decoded.root().children()[0]).unwrap();
                assert_eq!(
                    part.properties.get(&"CFrame".into()),
                    Some(&Variant::CFrame(frame))
                );
            }
        }
    }
    assert_eq!(canonical_count, 24);
}

#[test]
fn build_rejects_zero_workers() {
    let output = Command::new(ROJO_PATH)
        .args(["build", "--jobs", "0", "-o", "unused.rbxl"])
        .current_dir(get_working_dir_path())
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--jobs"));
}

#[test]
fn automated_release_uses_the_exact_unprefixed_version_tag() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(include_str!("../../.github/workflows/release.yaml")).unwrap();
    let steps = workflow["jobs"]["release-github"]["steps"]
        .as_sequence()
        .unwrap();
    let publish = steps
        .iter()
        .find(|step| step["name"].as_str() == Some("Create release"))
        .unwrap()["run"]
        .as_str()
        .unwrap();
    assert!(publish.contains("gh release create \"${{ needs.init.outputs.version }}\""));
    assert!(publish.contains("--target \"${{ github.sha }}\""));
    #[cfg(unix)]
    {
        let script = publish
            .replace("${{ needs.init.outputs.version }}", "1.2.3")
            .replace("${{ github.sha }}", "owned-build");
        let output = Command::new("bash")
            .arg("-c")
            .arg(format!(
                "gh() {{ [ \"$1\" = release ] && [ \"$2\" = create ] && [ \"$4\" = --target ] && [ \"$5\" = owned-build ] || return 2; printf '%s' \"$3\"; }}\n{script}"
            ))
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"1.2.3");
    }
}

#[test]
fn automated_release_rejects_existing_unprefixed_and_historical_tags() {
    let workflow: serde_yaml::Value =
        serde_yaml::from_str(include_str!("../../.github/workflows/release-checks.yaml")).unwrap();
    let steps = workflow["jobs"]["version"]["steps"].as_sequence().unwrap();
    let validation = steps
        .iter()
        .find(|step| step["name"].as_str() == Some("Check version bump"))
        .unwrap()["run"]
        .as_str()
        .unwrap();
    assert!(validation.contains("for TAG in \"$VERSION\" \"v$VERSION\""));
    assert!(validation.contains("\"refs/tags/$TAG\""));
    #[cfg(unix)]
    {
        let root = tempdir().unwrap();
        fs::write(root.path().join("VERSION"), "1.2.3\n").unwrap();
        let git = r#"git() {
            [ "$1" = fetch ] && return 0
            for argument in "$@"; do
                [ "$argument" = "$EXPECTED_TAG" ] && return 0
            done
            return 1
        }"#;
        for existing in ["", "refs/tags/1.2.3", "refs/tags/v1.2.3"] {
            let output = Command::new("bash")
                .arg("-c")
                .arg(format!("{git}\n{validation}"))
                .current_dir(root.path())
                .env("EXPECTED_TAG", existing)
                .output()
                .unwrap();
            assert_eq!(output.status.success(), existing.is_empty(), "{existing}");
        }
    }
}

fn run_build_test(test_name: &str) {
    let working_dir = get_working_dir_path();

    let input_path = Path::new(BUILD_TESTS_PATH).join(test_name);

    let output_dir = tempdir().expect("couldn't create temporary directory");
    let output_path = output_dir.path().join(format!("{}.rbxmx", test_name));

    let output = Command::new(ROJO_PATH)
        .args([
            "build",
            input_path.to_str().unwrap(),
            "-o",
            output_path.to_str().unwrap(),
        ])
        .env("RUST_LOG", "error")
        .current_dir(working_dir)
        .output()
        .expect("Couldn't start Rojo");

    print!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));

    assert!(output.status.success(), "Rojo did not exit successfully");

    let contents = fs::read_to_string(&output_path).expect("Couldn't read output file");

    let mut settings = insta::Settings::new();

    let snapshot_path = Path::new(BUILD_TESTS_PATH)
        .parent()
        .unwrap()
        .join("build-test-snapshots");

    settings.set_snapshot_path(snapshot_path);

    settings.bind(|| {
        assert_snapshot!(test_name, contents);
    });
}

#[test]
fn native_model_cli_reexport_updates_existing_binary_owner_tiny_number() {
    assert_native_model_cli_reexport_updates_existing_owner("rbxm");
}

#[test]
fn native_model_cli_reexport_updates_existing_xml_owner_tiny_number() {
    assert_native_model_cli_reexport_updates_existing_owner("rbxmx");
}

fn assert_native_model_cli_reexport_updates_existing_owner(extension: &str) {
    use rbx_dom_weak::{types::Variant, InstanceBuilder, WeakDom};

    let input = tempdir().unwrap();
    let project = input.path().join("project");
    let source = project.join("Source");
    fs::create_dir_all(&source).unwrap();
    fs::write(
        project.join("default.project.json"),
        r#"{"name":"NativePrecision","tree":{"$path":"Source"}}"#,
    )
    .unwrap();
    let make_dom = |value| {
        WeakDom::new(
            InstanceBuilder::new("Folder")
                .with_name("NativePrecision")
                .with_child(
                    InstanceBuilder::new("NumberValue")
                        .with_name("Owner")
                        .with_property("Value", Variant::Float64(value)),
                ),
        )
    };
    let owner = source.join(format!("Owner.{extension}"));
    let original = make_dom(5.0);
    match extension {
        "rbxm" => rbx_binary::to_writer(
            fs::File::create(&owner).unwrap(),
            &original,
            original.root().children(),
        )
        .unwrap(),
        "rbxmx" => rbx_xml::to_writer_default(
            fs::File::create(&owner).unwrap(),
            &original,
            original.root().children(),
        )
        .unwrap(),
        _ => unreachable!(),
    }
    let read_owner = || match extension {
        "rbxm" => rbx_binary::from_reader(fs::File::open(&owner).unwrap()).unwrap(),
        "rbxmx" => rbx_xml::from_reader(
            fs::File::open(&owner).unwrap(),
            rbx_xml::DecodeOptions::new(),
        )
        .unwrap(),
        _ => unreachable!(),
    };
    let assert_value = |dom: &WeakDom, expected| {
        let value = dom
            .descendants()
            .find(|instance| instance.name == "Owner")
            .unwrap();
        assert_eq!(value.class, "NumberValue");
        assert_eq!(
            value.properties.get(&"Value".into()),
            Some(&Variant::Float64(expected)),
            "{extension}"
        );
    };
    assert_value(&read_owner(), 5.0);
    let original_bytes = fs::read(&owner).unwrap();
    let changed = make_dom(5.0000005);
    let native = input.path().join("native.rbxm");
    rbx_binary::to_writer(
        fs::File::create(&native).unwrap(),
        &changed,
        &[changed.root_ref()],
    )
    .unwrap();
    let export = |native: &Path| {
        let output = Command::new(ROJO_PATH)
            .arg("syncback")
            .arg(&project)
            .arg("--input")
            .arg(native)
            .arg("--non-interactive")
            .current_dir(get_working_dir_path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{extension}, {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    export(&native);
    assert_value(&read_owner(), 5.0000005);
    assert_ne!(fs::read(&owner).unwrap(), original_bytes);
    let first_export = crate::rojo_test::package_sources::files(&project);
    for _ in 0..2 {
        export(&native);
        assert_value(&read_owner(), 5.0000005);
        assert_eq!(
            crate::rojo_test::package_sources::files(&project),
            first_export
        );
    }
    let rebuilt = input.path().join("rebuilt.rbxm");
    let output = Command::new(ROJO_PATH)
        .arg("build")
        .arg(&project)
        .arg("--output")
        .arg(&rebuilt)
        .current_dir(get_working_dir_path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{extension}, {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let decoded = rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
    assert_value(&decoded, 5.0000005);
    export(&rebuilt);
    assert_eq!(
        crate::rojo_test::package_sources::files(&project),
        first_export
    );
}

#[test]
fn child_order_cli_order_only_reexport_updates_script_directory_metadata() {
    use rbx_dom_weak::{types::Variant, InstanceBuilder, WeakDom};

    let input = tempdir().unwrap();
    let project = input.path().join("project");
    fs::create_dir_all(project.join("Source")).unwrap();
    fs::write(
        project.join("default.project.json"),
        r#"{
            "name":"ChildOrder", "tree":{"$path":"Source"},
            "syncbackRules":{"instancesAsDirectories":true}
        }"#,
    )
    .unwrap();
    let native = input.path().join("native.rbxm");
    let write_native = |order: [&str; 2]| {
        let mut packet = InstanceBuilder::new("ModuleScript")
            .with_name("Packet")
            .with_property("Source", "return 9");
        for name in order {
            packet.add_child(
                InstanceBuilder::new("ModuleScript")
                    .with_name(name)
                    .with_property("Source", format!("return {name:?}")),
            );
        }
        let dom = WeakDom::new(
            InstanceBuilder::new("Folder")
                .with_name("ChildOrder")
                .with_child(packet),
        );
        rbx_binary::to_writer(fs::File::create(&native).unwrap(), &dom, &[dom.root_ref()]).unwrap();
    };
    let export = |native: &Path| {
        let output = Command::new(ROJO_PATH)
            .arg("syncback")
            .arg(&project)
            .arg("--input")
            .arg(native)
            .arg("--non-interactive")
            .current_dir(get_working_dir_path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    let metadata_path = project.join("Source/Packet/init.meta.json");
    let read_order = || {
        let metadata: serde_json::Value =
            serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
        metadata["childOrder"].clone()
    };
    write_native(["Zed", "Alpha"]);
    export(&native);
    assert_eq!(
        read_order(),
        serde_json::json!([{"file":"Zed.luau"}, {"file":"Alpha.luau"}])
    );
    let first_export = crate::rojo_test::package_sources::files(&project);
    write_native(["Alpha", "Zed"]);
    export(&native);
    assert_eq!(
        read_order(),
        serde_json::json!([{"file":"Alpha.luau"}, {"file":"Zed.luau"}])
    );
    let reordered_export = crate::rojo_test::package_sources::files(&project);
    assert_ne!(first_export, reordered_export);
    for name in ["init.luau", "Alpha.luau", "Zed.luau"] {
        let path = format!("Source/Packet/{name}");
        assert_eq!(first_export.get(&path), reordered_export.get(&path));
        assert!(reordered_export.contains_key(&path), "{path}");
    }
    for _ in 0..2 {
        export(&native);
        assert_eq!(
            crate::rojo_test::package_sources::files(&project),
            reordered_export
        );
    }
    let rebuilt = input.path().join("rebuilt.rbxm");
    let output = Command::new(ROJO_PATH)
        .arg("build")
        .arg(&project)
        .arg("--output")
        .arg(&rebuilt)
        .current_dir(get_working_dir_path())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let decoded = rbx_binary::from_reader(fs::File::open(&rebuilt).unwrap()).unwrap();
    let packet = decoded
        .descendants()
        .find(|instance| instance.name == "Packet")
        .unwrap();
    assert_eq!(packet.class, "ModuleScript");
    assert_eq!(
        packet.properties.get(&"Source".into()),
        Some(&Variant::String("return 9".into()))
    );
    let names: Vec<_> = packet
        .children()
        .iter()
        .map(|child| decoded.get_by_ref(*child).unwrap().name.as_str())
        .collect();
    assert_eq!(names, ["Alpha", "Zed"]);
    export(&rebuilt);
    assert_eq!(
        crate::rojo_test::package_sources::files(&project),
        reordered_export
    );
}
