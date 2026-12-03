use rbx_dom_weak::{
    types::{ContentType, Variant},
    Instance, Ustr, UstrMap,
};
use rbx_reflection::{DefaultPropertyEvidence, PropertyKind, PropertySerialization, Scriptability};

use crate::{variant_eq::variant_eq_exact, Project};

/// Returns serializable properties allowed by the user-provided settings,
/// omitting concrete defaults except explicit null refs, which clear old links.
pub fn filter_properties<'inst>(
    project: &Project,
    inst: &'inst Instance,
) -> UstrMap<&'inst Variant> {
    let mut map: Vec<(Ustr, &Variant)> = Vec::with_capacity(inst.properties.len());
    filter_json_properties_preallocated(project, inst, &mut map);

    map.into_iter().collect()
}

/// Filters JSON properties, retaining explicit null refs and unknown defaults.
pub fn filter_json_properties_preallocated<'inst>(
    project: &Project,
    inst: &'inst Instance,
    allocation: &mut Vec<(Ustr, &'inst Variant)>,
) {
    filter_properties_preallocated(project, inst, allocation);
}

/// Fills `allocation` with allowed serializable properties. Only exact concrete
/// defaults are elided, and explicit null refs remain authoritative clears.
pub fn filter_properties_preallocated<'inst>(
    project: &Project,
    inst: &'inst Instance,
    allocation: &mut Vec<(Ustr, &'inst Variant)>,
) {
    let class_data = rbx_reflection_database::get()
        .unwrap()
        .classes
        .get(inst.class.as_str());

    let ignore_referents = project
        .syncback_rules
        .as_ref()
        .and_then(|rules| rules.ignore_referents)
        == Some(true);
    let predicate = |prop_name: &Ustr, prop_value: &Variant| {
        // Non-null refs use portable target attributes; explicit nulls need a
        // typed value so an old target cannot be restored on the next build.
        // Neither is authoritative when the user opted out of reference sync.
        if matches!(prop_value, Variant::Ref(target) if ignore_referents || target.is_some())
            || matches!(prop_value, Variant::UniqueId(_))
        {
            return true;
        }
        !can_write_property(project, &inst.class, prop_name)
    };

    if let Some(class_data) = class_data {
        for (name, value) in &inst.properties {
            if predicate(name, value) {
                continue;
            }
            let is_explicit_null = matches!(value, Variant::Ref(target) if target.is_none());
            let is_captured_default = matches!(
                class_data.concrete_default(name.as_str()),
                DefaultPropertyEvidence::Captured(default) if variant_eq_exact(value, default)
            );
            if is_explicit_null || !is_captured_default {
                allocation.push((*name, value));
            }
        }
    } else {
        for (name, value) in &inst.properties {
            if predicate(name, value) {
                continue;
            }
            allocation.push((*name, value));
        }
    }
}

/// Classifies captured empty binary/content values for diagnostics only. Their
/// emptiness is not evidence of a default and must never justify omitting them.
pub(crate) fn is_unset_value(value: &Variant) -> bool {
    match value {
        Variant::BinaryString(bytes) => AsRef::<[u8]>::as_ref(bytes).is_empty(),
        Variant::Content(content) => matches!(content.value(), ContentType::None),
        _ => false,
    }
}

pub(crate) fn can_write_property(project: &Project, class_name: &str, prop_name: &str) -> bool {
    if !should_property_serialize(class_name, prop_name) {
        return false;
    }
    if project
        .syncback_rules
        .as_ref()
        .and_then(|rules| rules.sync_unscriptable)
        != Some(false)
    {
        return true;
    }
    let database = rbx_reflection_database::get().unwrap();
    let mut current_class = class_name;
    while let Some(class) = database.classes.get(current_class) {
        if let Some(property) = class.properties.get(prop_name) {
            return !matches!(property.scriptability, Scriptability::None);
        }
        match class.superclass {
            Some(parent) => current_class = parent,
            None => break,
        }
    }
    true
}

fn should_property_serialize(class_name: &str, prop_name: &str) -> bool {
    let database = rbx_reflection_database::get().unwrap();
    let mut current_class_name = class_name;

    loop {
        let class_data = match database.classes.get(current_class_name) {
            Some(data) => data,
            None => return true,
        };
        if let Some(data) = class_data.properties.get(prop_name) {
            log::trace!("found {class_name}.{prop_name} on {current_class_name}");
            return match &data.kind {
                // It's not really clear if this can ever happen but I want to
                // support it just in case!
                PropertyKind::Alias { alias_for } => {
                    should_property_serialize(current_class_name, alias_for)
                }
                // Migrations and aliases are happily handled for us by parsers
                // so we don't really need to handle them.
                PropertyKind::Canonical { serialization } => {
                    !matches!(serialization, PropertySerialization::DoesNotSerialize)
                }
                kind => unimplemented!("unknown property kind {kind:?}"),
            };
        } else if let Some(super_class) = class_data.superclass {
            current_class_name = super_class;
        } else {
            break;
        }
    }
    true
}

#[cfg(test)]
mod test {
    use super::*;
    use memofs::Vfs;
    use rbx_dom_weak::{
        types::{BinaryString, CFrame, Content, Matrix3, Vector2, Vector3},
        ustr, InstanceBuilder, WeakDom,
    };

    fn load_project() -> (tempfile::TempDir, Project) {
        let temp = tempfile::tempdir().unwrap();
        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let path = temp.path().join("default.project.json");
        vfs.write(&path, r#"{"name":"Test","tree":{"$className":"Folder"}}"#)
            .unwrap();
        let project = Project::load_exact(&vfs, &path, Some("Test")).unwrap();
        (temp, project)
    }

    #[test]
    fn persistence_ref_filters_respect_every_ignore_referents_policy() {
        use rbx_dom_weak::types::Ref;

        let (_temp, mut project) = load_project();
        for ignored in [None, Some(false), Some(true)] {
            let mut rules = serde_json::json!({});
            if let Some(ignored) = ignored {
                rules["ignoreReferents"] = ignored.into();
            }
            project.syncback_rules = Some(serde_json::from_value(rules).unwrap());
            for class in ["ObjectValue", "NotARealClass"] {
                for target in [Ref::none(), Ref::new()] {
                    let dom = WeakDom::new(
                        InstanceBuilder::new(class).with_property("Value", Variant::Ref(target)),
                    );
                    let expected = target.is_none() && ignored != Some(true);
                    assert_eq!(
                        filter_properties(&project, dom.root()).contains_key(&ustr("Value")),
                        expected
                    );
                    let mut values = Vec::new();
                    filter_properties_preallocated(&project, dom.root(), &mut values);
                    assert_eq!(!values.is_empty(), expected);
                    values.clear();
                    filter_json_properties_preallocated(&project, dom.root(), &mut values);
                    assert_eq!(!values.is_empty(), expected);
                }
            }
        }
    }

    #[test]
    fn all_persistence_filters_keep_near_defaults_and_omit_native_defaults() {
        let (_temp, project) = load_project();
        for value in [
            0.0_f32,
            -0.0,
            f32::from_bits(1),
            -f32::from_bits(1),
            0.0000005,
            -0.0000005,
            0.000002,
        ] {
            let name = ustr("Transparency");
            let value = Variant::Float32(value);
            let dom = WeakDom::new(InstanceBuilder::new("Part").with_property(name, value.clone()));
            let expected = if value == Variant::Float32(0.0) {
                vec![]
            } else {
                vec![(name, &value)]
            };
            let mut raw = Vec::new();
            filter_properties_preallocated(&project, dom.root(), &mut raw);
            assert_eq!(raw, expected);
            let mut json = Vec::new();
            filter_json_properties_preallocated(&project, dom.root(), &mut json);
            assert_eq!(json, expected);
            assert_eq!(
                filter_properties(&project, dom.root()).contains_key(&name),
                !expected.is_empty()
            );
        }
        let database = rbx_reflection_database::get().unwrap();
        for (class, prop) in [
            ("NumberValue", "Value"),
            ("Part", "CFrame"),
            ("Part", "Size"),
        ] {
            let observed = database.classes[class].default_properties.get(prop);
            let authored = if class == "NumberValue" {
                assert!(observed.is_none());
                Variant::Float64(0.0)
            } else {
                observed.unwrap().clone()
            };
            let mut changed = authored.clone();
            match &mut changed {
                Variant::Float64(value) => *value += 0.0000005,
                Variant::CFrame(value) => value.position.x += 0.0000005,
                Variant::Vector3(value) => value.x = f32::from_bits(value.x.to_bits() + 1),
                _ => panic!("Expected a numeric default for {class}.{prop}."),
            }
            assert_ne!(changed, authored);
            let name = ustr(prop);
            for (value, changed) in [(&authored, false), (&changed, true)] {
                let kept = observed.is_none() || changed;
                let dom =
                    WeakDom::new(InstanceBuilder::new(class).with_property(name, value.clone()));
                assert_eq!(
                    filter_properties(&project, dom.root()).contains_key(&name),
                    kept,
                    "{class}.{prop} = {value:?}"
                );
                let mut raw = Vec::new();
                filter_properties_preallocated(&project, dom.root(), &mut raw);
                assert_eq!(!raw.is_empty(), kept);
            }
        }
        for class in ["Folder", "ModuleScript", "Part"] {
            let name = ustr("Archivable");
            let value = Variant::Bool(true);
            let dom = WeakDom::new(InstanceBuilder::new(class).with_property(name, value.clone()));
            assert_eq!(
                filter_properties(&project, dom.root()).get(&name),
                Some(&&value),
                "A policy value does not establish a native default for {class}.{name}."
            );
        }
    }

    /// Unknown defaults are not evidence that captured empty values may be omitted.
    #[test]
    fn binary_strings_without_defaults_are_always_kept() {
        let (_temp, project) = load_project();
        for (class, property) in [
            ("Folder", "FutureBinary"),
            ("NotARealClass", "SerializedOverrides"),
        ] {
            let name = ustr(property);
            for bytes in [Vec::new(), vec![1, 2, 3]] {
                let dom = WeakDom::new(
                    InstanceBuilder::new(class)
                        .with_property(name, BinaryString::from(bytes.clone())),
                );
                let filtered = filter_properties(&project, dom.root());
                assert!(
                    filtered.contains_key(&name),
                    "{class} with {} bytes",
                    bytes.len()
                );
            }
        }
    }

    #[test]
    fn binary_strings_with_concrete_defaults_keep_only_non_defaults() {
        let (_temp, project) = load_project();
        let name = ustr("SerializedOverrides");
        let default = Variant::BinaryString(Vec::new().into());
        assert_eq!(
            rbx_reflection_database::get().unwrap().classes["Part"].default_properties
                ["SerializedOverrides"],
            default
        );
        for (bytes, kept) in [(Vec::new(), false), (vec![1, 2, 3], true)] {
            let dom = WeakDom::new(
                InstanceBuilder::new("Part").with_property(name, BinaryString::from(bytes)),
            );
            assert_eq!(
                filter_properties(&project, dom.root()).contains_key(&name),
                kept
            );
        }
    }

    #[test]
    fn content_without_defaults_is_always_kept() {
        let (_temp, project) = load_project();
        let name = ustr("ExplorerIconContent");
        for class in ["Folder", "NotARealClass"] {
            for (content, kept) in [
                (Content::none(), true),
                (Content::from_uri(""), true),
                (Content::from_uri("rbxassetid://1"), true),
            ] {
                let dom = WeakDom::new(InstanceBuilder::new(class).with_property(name, content));
                assert_eq!(
                    filter_properties(&project, dom.root()).contains_key(&name),
                    kept,
                    "{class} keeping {kept}"
                );
            }
        }
    }

    /// Historical default values remain authored data when current evidence is unknown.
    #[test]
    fn non_finite_composites_with_unknown_defaults_are_kept() {
        let (_temp, project) = load_project();
        assert!(
            !rbx_reflection_database::get().unwrap().classes["UISizeConstraint"]
                .default_properties
                .contains_key("MaxSize")
        );
        let cases = [
            (
                "UISizeConstraint",
                "MaxSize",
                Vector2::new(f32::INFINITY, f32::INFINITY).into(),
                true,
            ),
            (
                "UISizeConstraint",
                "MaxSize",
                Vector2::new(300.0, f32::INFINITY).into(),
                true,
            ),
            (
                "UISizeConstraint",
                "MaxSize",
                Vector2::new(f32::MAX, f32::MAX).into(),
                true,
            ),
            (
                "Model",
                "ModelMeshCFrame",
                Variant::CFrame(CFrame::new(
                    Vector3::new(f32::NAN, f32::NAN, f32::NAN),
                    Matrix3::identity(),
                )),
                true,
            ),
        ];
        for (class, prop, value, kept) in cases {
            let name = ustr(prop);
            let dom = WeakDom::new(InstanceBuilder::new(class).with_property(name, value.clone()));
            assert_eq!(
                filter_properties(&project, dom.root()).contains_key(&name),
                kept,
                "{class}.{prop} = {value:?}"
            );
        }
    }

    #[test]
    fn explicit_null_refs_are_kept_but_non_null_refs_use_links() {
        let (_temp, project) = load_project();
        let name = ustr("Value");
        for (value, kept) in [
            (rbx_dom_weak::types::Ref::none(), true),
            (rbx_dom_weak::types::Ref::new(), false),
        ] {
            let dom = WeakDom::new(
                InstanceBuilder::new("ObjectValue").with_property(name, Variant::Ref(value)),
            );
            assert_eq!(
                filter_properties(&project, dom.root()).contains_key(&name),
                kept
            );
        }
    }

    #[test]
    fn authored_script_guids_survive_without_synthesizing_absent_guids() {
        let (_temp, project) = load_project();
        let name = ustr("ScriptGuid");
        for class in ["Script", "LocalScript", "ModuleScript"] {
            let dom = WeakDom::new(InstanceBuilder::new(class));
            assert!(!filter_properties(&project, dom.root()).contains_key(&name));
            let dom = WeakDom::new(InstanceBuilder::new(class).with_property(name, ""));
            assert_eq!(
                filter_properties(&project, dom.root()).get(&name),
                Some(&&Variant::String(String::new()))
            );
            let guid = Variant::String("{12345678-1234-1234-1234-123456789abc}".into());
            let dom = WeakDom::new(InstanceBuilder::new(class).with_property(name, guid.clone()));
            assert_eq!(
                filter_properties(&project, dom.root()).get(&name),
                Some(&&guid)
            );
        }
    }

    #[test]
    fn explicit_unscriptable_exclusion_still_omits_script_guid() {
        let mut project: Project = crate::json::from_str(
            r#"{
            "name":"Test", "tree":{"$className":"Folder"},
            "syncbackRules":{"syncUnscriptable":false}
        }"#,
        )
        .unwrap();
        project.file_location = "default.project.json".into();
        for class in ["Script", "LocalScript", "ModuleScript"] {
            let dom =
                WeakDom::new(InstanceBuilder::new(class).with_property("ScriptGuid", "captured"));
            assert!(!filter_properties(&project, dom.root()).contains_key(&ustr("ScriptGuid")));
        }
    }

    #[test]
    fn properties_with_defaults_still_compare_against_them() {
        let (_temp, project) = load_project();
        let name = ustr("Transparency");
        for (value, kept) in [(0.0, false), (0.5, true)] {
            let dom = WeakDom::new(
                InstanceBuilder::new("Part").with_property(name, Variant::Float32(value)),
            );
            assert_eq!(
                filter_properties(&project, dom.root()).contains_key(&name),
                kept,
                "Transparency {value}"
            );
        }
    }
}
