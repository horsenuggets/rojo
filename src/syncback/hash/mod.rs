//! Hashing utilities for a WeakDom.
mod variant;

pub use variant::*;

use blake3::{Hash, Hasher};
use rbx_dom_weak::{
    types::{Ref, Variant},
    Instance, Ustr, WeakDom,
};
use rbx_reflection::DefaultPropertyEvidence;
use std::collections::HashMap;

use crate::{variant_eq::variant_eq_exact, Project};

use super::{descendants, filter_json_properties_preallocated, filter_properties_preallocated};

#[derive(Clone, Copy)]
enum PropertyHashMode {
    Raw,
    Json,
    Binary,
}

/// Returns a map of every `Ref` in the `WeakDom` to a hashed version of the
/// `Instance` it points to, including the properties and descendants of the
/// `Instance`.
///
/// The hashes **do** include the descendants of the Instances in them,
/// so they should only be used for comparing subtrees directly.
pub fn hash_tree(project: &Project, dom: &WeakDom, root_ref: Ref) -> HashMap<Ref, Hash> {
    hash_tree_with_mode(project, dom, root_ref, PropertyHashMode::Raw)
}

pub fn hash_json_tree(project: &Project, dom: &WeakDom, root_ref: Ref) -> HashMap<Ref, Hash> {
    hash_tree_with_mode(project, dom, root_ref, PropertyHashMode::Json)
}

pub fn hash_binary_tree(project: &Project, dom: &WeakDom, root_ref: Ref) -> HashMap<Ref, Hash> {
    hash_tree_with_mode(project, dom, root_ref, PropertyHashMode::Binary)
}

fn hash_tree_with_mode(
    project: &Project,
    dom: &WeakDom,
    root_ref: Ref,
    mode: PropertyHashMode,
) -> HashMap<Ref, Hash> {
    let mut order = descendants(dom, root_ref);
    let mut map: HashMap<Ref, Hash> = HashMap::with_capacity(order.len());

    let mut prop_list = Vec::with_capacity(2);
    let mut child_hashes = Vec::new();

    while let Some(referent) = order.pop() {
        let inst = dom.get_by_ref(referent).unwrap();
        let mut hasher = hash_inst_filtered(project, inst, &mut prop_list, mode);
        add_children(inst, &map, &mut child_hashes, &mut hasher);

        map.insert(referent, hasher.finalize());
    }

    map
}

/// Hashes a single Instance from the provided WeakDom, if it exists.
///
/// This function filters properties using user-provided syncing rules from
/// the passed project.
#[inline]
pub fn hash_json_instance(project: &Project, dom: &WeakDom, referent: Ref) -> Option<Hash> {
    let mut prop_list = Vec::with_capacity(2);
    let inst = dom.get_by_ref(referent)?;

    Some(hash_inst_filtered(project, inst, &mut prop_list, PropertyHashMode::Json).finalize())
}

/// Adds the hashes of children for an Instance to the provided Hasher.
fn add_children(
    inst: &Instance,
    map: &HashMap<Ref, Hash>,
    child_hashes: &mut Vec<[u8; 32]>,
    hasher: &mut Hasher,
) {
    for child_ref in inst.children() {
        if let Some(hash) = map.get(child_ref) {
            child_hashes.push(*hash.as_bytes())
        } else {
            panic!("Invariant violated: child not hashed before parent")
        }
    }
    // Sibling order is persisted, so a permutation must invalidate the subtree hash.
    for hash in child_hashes.drain(..) {
        hasher.update(&hash);
    }
}

/// Performs hashing on an Instance using a filtered property list.
/// Does not include the hashes of any children.
fn hash_inst_filtered<'inst>(
    project: &Project,
    inst: &'inst Instance,
    prop_list: &mut Vec<(Ustr, &'inst Variant)>,
    mode: PropertyHashMode,
) -> Hasher {
    match mode {
        PropertyHashMode::Raw | PropertyHashMode::Binary => {
            filter_properties_preallocated(project, inst, prop_list)
        }
        PropertyHashMode::Json => filter_json_properties_preallocated(project, inst, prop_list),
    }

    hash_inst_prefilled(inst, prop_list, mode)
}

/// Performs hashing on an Instance using a pre-filled list of properties.
/// It is assumed the property list is **not** sorted, so it is sorted in-line.
fn hash_inst_prefilled<'inst>(
    inst: &'inst Instance,
    prop_list: &mut Vec<(Ustr, &'inst Variant)>,
    mode: PropertyHashMode,
) -> Hasher {
    let hash_value = match mode {
        PropertyHashMode::Raw | PropertyHashMode::Binary => hash_exact_variant,
        PropertyHashMode::Json => hash_json_variant,
    };
    let mut hasher = Hasher::new();
    hasher.update(inst.name.as_bytes());
    hasher.update(inst.class.as_bytes());

    prop_list.sort_unstable_by_key(|(name, _)| *name);

    let descriptor = rbx_reflection_database::get()
        .unwrap()
        .classes
        .get(inst.class.as_str());

    if let Some(descriptor) = descriptor {
        for (name, value) in prop_list.drain(..) {
            hasher.update(name.as_bytes());
            if let DefaultPropertyEvidence::Captured(default) =
                descriptor.concrete_default(name.as_str())
            {
                if !variant_eq_exact(default, value) {
                    hash_value(&mut hasher, value)
                }
            } else {
                hash_value(&mut hasher, value)
            }
        }
    } else {
        for (name, value) in prop_list.drain(..) {
            hasher.update(name.as_bytes());
            hash_value(&mut hasher, value)
        }
    }

    hasher
}

#[cfg(test)]
mod tests {
    use super::*;
    use memofs::Vfs;
    use rbx_dom_weak::{types::Vector3, ustr, InstanceBuilder};

    #[test]
    fn near_defaults_affect_persistence_hashes_but_true_defaults_are_omitted() {
        let temp = tempfile::tempdir().unwrap();
        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let path = temp.path().join("default.project.json");
        vfs.write(&path, r#"{"name":"Test","tree":{"$className":"Folder"}}"#)
            .unwrap();
        let project = Project::load_exact(&vfs, &path, Some("Test")).unwrap();
        let database = rbx_reflection_database::get().unwrap();
        for (class, prop) in [
            ("NumberValue", "Value"),
            ("Part", "Transparency"),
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
                Variant::Float32(value) => *value = 0.0000005,
                Variant::Float64(value) => *value = 0.0000005,
                Variant::CFrame(value) => value.position = Vector3::new(0.0000005, 0.0, 0.0),
                Variant::Vector3(value) => value.x = f32::from_bits(value.x.to_bits() + 1),
                _ => panic!("Expected a numeric default for {class}.{prop}."),
            }
            let name = ustr(prop);
            let empty = WeakDom::new(InstanceBuilder::new(class));
            let baseline = WeakDom::new(InstanceBuilder::new(class).with_property(name, authored));
            let near = WeakDom::new(InstanceBuilder::new(class).with_property(name, changed));
            for mode in [
                PropertyHashMode::Raw,
                PropertyHashMode::Json,
                PropertyHashMode::Binary,
            ] {
                let hash = |dom: &WeakDom| {
                    hash_inst_filtered(&project, dom.root(), &mut Vec::new(), mode).finalize()
                };
                assert_eq!(
                    hash(&empty) == hash(&baseline),
                    observed.is_some(),
                    "{class}.{prop}"
                );
                assert_ne!(hash(&empty), hash(&near), "{class}.{prop}");
            }
            // Call the prefilled boundary directly so a default comparison cannot
            // hide behind the earlier property filter.
            for mode in [PropertyHashMode::Raw, PropertyHashMode::Json] {
                let hash = |dom: &WeakDom| {
                    let mut props = vec![(name, &dom.root().properties[&name])];
                    hash_inst_prefilled(dom.root(), &mut props, mode).finalize()
                };
                assert_ne!(hash(&baseline), hash(&near), "{class}.{prop}");
            }
        }
    }

    #[test]
    fn binary_persistence_hashes_distinguish_tiny_nondefault_numeric_changes() {
        let temp = tempfile::tempdir().unwrap();
        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let path = temp.path().join("default.project.json");
        vfs.write(&path, r#"{"name":"Test","tree":{"$className":"Folder"}}"#)
            .unwrap();
        let project = Project::load_exact(&vfs, &path, Some("Test")).unwrap();
        for (class, property, before, after) in [
            (
                "NumberValue",
                "Value",
                Variant::Float64(5.0),
                Variant::Float64(5.0000005),
            ),
            (
                "Part",
                "Transparency",
                Variant::Float32(0.5),
                Variant::Float32(f32::from_bits(0.5_f32.to_bits() + 1)),
            ),
        ] {
            let old = WeakDom::new(InstanceBuilder::new(class).with_property(property, before));
            let new = WeakDom::new(InstanceBuilder::new(class).with_property(property, after));
            for hash in [hash_tree, hash_binary_tree] {
                assert_ne!(
                    hash(&project, &old, old.root_ref())[&old.root_ref()],
                    hash(&project, &new, new.root_ref())[&new.root_ref()],
                    "{class}.{property}"
                );
            }
        }
    }

    #[test]
    fn subtree_hashes_preserve_every_sibling_permutation() {
        let temp = tempfile::tempdir().unwrap();
        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let path = temp.path().join("default.project.json");
        vfs.write(&path, r#"{"name":"Test","tree":{"$className":"Folder"}}"#)
            .unwrap();
        let project = Project::load_exact(&vfs, &path, Some("Test")).unwrap();
        for hash in [hash_tree, hash_json_tree, hash_binary_tree] {
            let mut root_hashes = std::collections::HashSet::new();
            let mut packet_hashes = std::collections::HashSet::new();
            for order in [
                [1, 2, 3],
                [1, 3, 2],
                [2, 1, 3],
                [2, 3, 1],
                [3, 1, 2],
                [3, 2, 1],
            ] {
                let mut packet = InstanceBuilder::new("Folder").with_name("Packet");
                for value in order {
                    packet.add_child(
                        InstanceBuilder::new("NumberValue")
                            .with_name("Twin")
                            .with_property("Value", f64::from(value)),
                    );
                }
                let dom = WeakDom::new(InstanceBuilder::new("Folder").with_child(packet));
                let hashes = hash(&project, &dom, dom.root_ref());
                assert!(root_hashes.insert(hashes[&dom.root_ref()]), "{order:?}");
                assert!(
                    packet_hashes.insert(hashes[&dom.root().children()[0]]),
                    "{order:?}"
                );
            }
        }
    }

    #[test]
    fn subtree_hashes_preserve_duplicate_sibling_multiplicity_and_positions() {
        let temp = tempfile::tempdir().unwrap();
        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let path = temp.path().join("default.project.json");
        vfs.write(&path, r#"{"name":"Test","tree":{"$className":"Folder"}}"#)
            .unwrap();
        let project = Project::load_exact(&vfs, &path, Some("Test")).unwrap();
        for hash in [hash_tree, hash_json_tree, hash_binary_tree] {
            let mut hashes = std::collections::HashSet::new();
            for order in [
                vec![],
                vec![1],
                vec![1, 1],
                vec![1, 1, 2],
                vec![1, 2, 1],
                vec![2, 1, 1],
                vec![1, 2, 2],
            ] {
                let make_dom = || {
                    let mut root = InstanceBuilder::new("Folder");
                    for value in &order {
                        root.add_child(
                            InstanceBuilder::new("NumberValue")
                                .with_name("Twin")
                                .with_property("Value", f64::from(*value)),
                        );
                    }
                    WeakDom::new(root)
                };
                let first = make_dom();
                let second = make_dom();
                let first_hash = hash(&project, &first, first.root_ref())[&first.root_ref()];
                let second_hash = hash(&project, &second, second.root_ref())[&second.root_ref()];
                assert_eq!(first_hash, second_hash, "{order:?}");
                assert!(hashes.insert(first_hash), "{order:?}");
            }
        }
    }
}
