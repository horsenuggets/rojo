//! Defines the algorithm for applying generated patches.

use std::{
    collections::{HashMap, HashSet},
    mem::take,
};

use rbx_dom_weak::{
    types::{Ref, Variant},
    ustr, Ustr,
};

use super::{
    patch::{AppliedPatchSet, AppliedPatchUpdate, PatchSet, PatchUpdate},
    InstanceSnapshot, RojoTree,
};
use crate::{RojoRef, REF_ID_ATTRIBUTE_NAME, REF_POINTER_ATTRIBUTE_PREFIX};

/// Consumes the input `PatchSet`, applying all of its prescribed changes to the
/// tree and returns an `AppliedPatchSet`, which can be used to keep another
/// tree in sync with Rojo's.
#[profiling::function]
pub fn apply_patch_set(tree: &mut RojoTree, patch_set: PatchSet) -> AppliedPatchSet {
    try_apply_patch_set(tree, patch_set).expect("Invalid patch set")
}

/// Validates the complete final parent graph before making any changes.
/// Structural references are tree IDs, not transient snapshot IDs.
/// Updates and additions must target instances that survive the final removals.
/// Descendants explicitly moved out of a removed subtree survive with their identities.
pub fn validate_patch_set(tree: &RojoTree, patch_set: &PatchSet) -> anyhow::Result<()> {
    // Ordinary source edits must stay scoped to the edited instances, not walk
    // the entire project merely because structural patches are supported.
    if patch_set.removed_instances.is_empty()
        && patch_set
            .updated_instances
            .iter()
            .all(|update| update.changed_parent.is_none())
    {
        for update in &patch_set.updated_instances {
            anyhow::ensure!(
                tree.get_instance(update.id).is_some(),
                "Updated instance does not exist"
            );
        }
        for addition in &patch_set.added_instances {
            anyhow::ensure!(
                tree.get_instance(addition.parent_id).is_some(),
                "Addition parent does not exist"
            );
        }
        return Ok(());
    }
    let root = tree.get_root_id();
    let exists = |id: Ref| tree.get_instance(id).is_some();
    let removed: HashSet<_> = patch_set.removed_instances.iter().copied().collect();
    for id in &removed {
        anyhow::ensure!(*id != root, "Cannot remove the tree root");
        anyhow::ensure!(exists(*id), "Removed instance does not exist");
    }
    // Only reparented instances differ from the current tree, which is acyclic.
    // Resolving just the ancestry the checks below need keeps a single move from
    // indexing every instance in the project.
    let mut parents: HashMap<Ref, Ref> = HashMap::new();
    for update in &patch_set.updated_instances {
        anyhow::ensure!(exists(update.id), "Updated instance does not exist");
        if let Some(parent) = update.changed_parent {
            anyhow::ensure!(update.id != root, "Cannot reparent the tree root");
            anyhow::ensure!(exists(parent), "Parent does not exist");
            anyhow::ensure!(
                parents.insert(update.id, parent).is_none(),
                "Duplicate reparent update"
            );
        }
    }
    let final_parent = |id: Ref| -> Ref {
        parents
            .get(&id)
            .copied()
            .unwrap_or_else(|| tree.get_instance(id).unwrap().parent())
    };

    // Any cycle in the final graph runs through a reparented instance, so walking
    // up from each of them finds every cycle. Instances already proven to reach the
    // root end later walks, so a batch visits each ancestor at most once.
    let mut reaches_root: HashSet<Ref> = HashSet::new();
    for &start in parents.keys() {
        let mut path = Vec::new();
        let mut visiting = HashSet::new();
        let mut current = start;
        while current != root && !reaches_root.contains(&current) {
            anyhow::ensure!(visiting.insert(current), "Patch would create a cycle");
            path.push(current);
            current = final_parent(current);
        }
        reaches_root.extend(path);
    }

    // Resolve against the final graph, not update order or the old ancestry. Each
    // ancestor's answer is cached, so siblings share one walk instead of repeating it.
    let mut survival: HashMap<Ref, bool> = HashMap::new();
    let mut survives = |id: Ref| -> bool {
        let mut path = Vec::new();
        let mut current = id;
        let result = loop {
            if let Some(&known) = survival.get(&current) {
                break known;
            }
            if removed.contains(&current) {
                break false;
            }
            if current == root {
                break true;
            }
            path.push(current);
            current = final_parent(current);
        };
        for visited in path {
            survival.insert(visited, result);
        }
        result
    };
    for update in &patch_set.updated_instances {
        anyhow::ensure!(
            survives(update.id),
            "Updated instance is removed by the patch"
        );
    }
    for addition in &patch_set.added_instances {
        anyhow::ensure!(
            exists(addition.parent_id) && survives(addition.parent_id),
            "Addition parent does not survive the patch"
        );
    }
    Ok(())
}

/// Applies a valid patch atomically with respect to structural validation errors.
/// Invalid input leaves the tree and all its metadata indexes untouched.
pub fn try_apply_patch_set(
    tree: &mut RojoTree,
    patch_set: PatchSet,
) -> anyhow::Result<AppliedPatchSet> {
    validate_patch_set(tree, &patch_set)?;
    let mut context = PatchApplyContext::default();
    context.applied_patch_set.departed_parents.extend(
        patch_set
            .removed_instances
            .iter()
            .filter_map(|id| tree.get_instance(*id).map(|instance| instance.parent())),
    );
    let root = tree.get_root_id();

    // Staging movers under the root breaks old ancestry without cloning or deleting
    // anything. A valid final graph can then be assembled in any update order.
    let moves: Vec<_> = patch_set
        .updated_instances
        .iter()
        .filter_map(|update| {
            let parent = update.changed_parent?;
            let previous = tree.get_instance(update.id).unwrap().parent();
            (previous != parent).then(|| {
                context.applied_patch_set.departed_parents.insert(previous);
                (update.id, parent)
            })
        })
        .collect();
    for &(id, _) in &moves {
        tree.reparent(id, root)?;
    }
    for (id, parent) in moves {
        tree.reparent(id, parent)?;
    }

    {
        profiling::scope!("removals");
        for removed_id in patch_set.removed_instances {
            // An earlier removal may already have removed this descendant.
            if tree.get_instance(removed_id).is_some() {
                apply_remove_instance(&mut context, tree, removed_id);
            }
        }
    }

    {
        profiling::scope!("additions");
        for add_patch in patch_set.added_instances {
            apply_add_child(&mut context, tree, add_patch.parent_id, add_patch.instance);
        }
    }

    {
        profiling::scope!("updates");
        // Updates need to be applied after additions, which reduces the complexity
        // of updates significantly.
        for update_patch in patch_set.updated_instances {
            apply_update_child(&mut context, tree, update_patch);
        }
    }

    Ok(finalize_patch_application(context, tree))
}

/// All of the ephemeral state needing during application of a patch.
#[derive(Default)]
struct PatchApplyContext {
    /// A map from transient snapshot IDs (generated by snapshot middleware) to
    /// instance IDs in the actual tree. These are both the same data type so
    /// that they fit into the same `Variant::Ref` type.
    ///
    /// At this point in the patch process, IDs in instance properties have been
    /// partially translated from 'snapshot space' into 'tree space' by the
    /// patch computation process. An ID not existing in this map means either:
    ///
    /// 1. The ID is already in tree space and refers to an instance that
    ///    existed in the tree before this patch was applied.
    ///
    /// 2. The ID if in snapshot space, but points to an instance that was not
    ///    part of the snapshot that was put through the patch computation
    ///    function.
    ///
    /// #2 should not occur in well-formed projects, but is indistinguishable
    /// from #1 right now. It could happen if two model files try to reference
    /// eachother.
    snapshot_id_to_instance_id: HashMap<Ref, Ref>,

    /// Tracks all of the instances added by this patch that have refs that need
    /// to be rewritten.
    has_refs_to_rewrite: HashSet<Ref>,

    /// Tracks the latest attribute target for each owner's ref property. This has
    /// to be handled after everything else is done just like normal referent
    /// properties.
    attribute_refs_to_rewrite: HashMap<Ref, HashMap<Ustr, String>>,

    /// The current applied patch result, describing changes made to the tree.
    applied_patch_set: AppliedPatchSet,
}

/// Finalize this patch application, consuming the context, applying any
/// deferred property updates, and returning the finally applied patch set.
///
/// Ref properties from snapshots refer to eachother via snapshot ID. Some of
/// these properties are transformed when the patch is computed, notably the
/// instances that the patch computing method is able to pair up.
///
/// The remaining Ref properties need to be handled during patch application,
/// where we build up a map of snapshot IDs to instance IDs as they're created,
/// then apply properties all at once at the end.
#[profiling::function]
fn finalize_patch_application(context: PatchApplyContext, tree: &mut RojoTree) -> AppliedPatchSet {
    for id in context.has_refs_to_rewrite {
        // This should always succeed since instances marked as added in our
        // patch should be added without fail.
        let mut instance = tree
            .get_instance_mut(id)
            .expect("Invalid instance ID in deferred property map");

        for value in instance.properties_mut().values_mut() {
            if let Variant::Ref(referent) = value {
                if let Some(&instance_referent) = context.snapshot_id_to_instance_id.get(referent) {
                    *value = Variant::Ref(instance_referent);
                }
            }
        }
    }

    // This is to get around the fact that `RojoTre::get_specified_id` borrows
    // the tree as immutable, but we need to hold a mutable reference to it.
    // Not exactly elegant, but it does the job.
    let mut real_rewrites = Vec::new();
    for (id, map) in context.attribute_refs_to_rewrite {
        for (prop_name, prop_value) in map {
            if let Some(target) = tree.get_specified_id(&RojoRef::new(prop_value)) {
                real_rewrites.push((prop_name, Variant::Ref(target)))
            }
        }
        let mut instance = tree
            .get_instance_mut(id)
            .expect("Invalid instance ID in deferred attribute ref map");
        instance.properties_mut().extend(real_rewrites.drain(..));
    }

    context.applied_patch_set
}

fn apply_remove_instance(context: &mut PatchApplyContext, tree: &mut RojoTree, removed_id: Ref) {
    tree.remove(removed_id);
    context.applied_patch_set.removed.push(removed_id);
}

fn apply_add_child(
    context: &mut PatchApplyContext,
    tree: &mut RojoTree,
    parent_id: Ref,
    mut snapshot: InstanceSnapshot,
) {
    let snapshot_id = snapshot.snapshot_id;
    let children = take(&mut snapshot.children);

    // If an object we're adding has a non-null referent, we'll note this
    // instance down as needing to be revisited later.
    let has_refs = snapshot.properties.values().any(|value| match value {
        Variant::Ref(value) => value.is_some(),
        _ => false,
    });

    let explicit_null_refs: HashSet<_> = snapshot
        .properties
        .iter()
        .filter_map(|(&name, value)| {
            matches!(value, Variant::Ref(target) if target.is_none()).then_some(name)
        })
        .collect();
    let id = tree.insert_instance(parent_id, snapshot);
    context.applied_patch_set.added.push(id);

    if has_refs {
        context.has_refs_to_rewrite.insert(id);
    }

    if snapshot_id.is_some() {
        context.snapshot_id_to_instance_id.insert(snapshot_id, id);
    }

    for child in children {
        apply_add_child(context, tree, id, child);
    }

    defer_ref_properties(tree, id, context, &explicit_null_refs);
}

fn apply_update_child(context: &mut PatchApplyContext, tree: &mut RojoTree, patch: PatchUpdate) {
    let mut applied_patch = AppliedPatchUpdate::new(patch.id);
    applied_patch.changed_parent = patch.changed_parent;

    if let Some(metadata) = patch.changed_metadata {
        let structural = !tree
            .get_metadata(patch.id)
            .unwrap()
            .has_same_structure(&metadata);
        tree.update_metadata(patch.id, metadata.clone());
        if structural {
            applied_patch.changed_metadata = Some(metadata);
        }
    }

    let mut instance = match tree.get_instance_mut(patch.id) {
        Some(instance) => instance,
        None => {
            log::warn!(
                "Patch misapplication: Instance {:?}, referred to by update patch, did not exist.",
                patch.id
            );
            return;
        }
    };

    if let Some(name) = patch.changed_name {
        *instance.name_mut() = name.clone();
        applied_patch.changed_name = Some(name);
    }

    if let Some(class_name) = patch.changed_class_name {
        instance.set_class_name(class_name);
        applied_patch.changed_class_name = Some(class_name);
    }

    let explicit_null_refs: HashSet<_> = patch
        .changed_properties
        .iter()
        .filter_map(|(&name, value)| {
            matches!(value, Some(Variant::Ref(target)) if target.is_none()).then_some(name)
        })
        .collect();
    if let Some(pending) = context.attribute_refs_to_rewrite.get_mut(&patch.id) {
        for property in &explicit_null_refs {
            pending.remove(property);
        }
    }
    for (key, property_entry) in patch.changed_properties {
        match property_entry {
            // Ref values need to be potentially rewritten from snapshot IDs to
            // instance IDs if they referred to an instance that was created as
            // part of this patch.
            Some(Variant::Ref(referent)) => {
                // If our ID is not found in this map, then it either refers to
                // an existing instance NOT added by this patch, or there was an
                // error. See `PatchApplyContext::snapshot_id_to_instance_id`
                // for more info.
                let new_referent = context
                    .snapshot_id_to_instance_id
                    .get(&referent)
                    .copied()
                    .unwrap_or(referent);

                instance
                    .properties_mut()
                    .insert(key, Variant::Ref(new_referent));
            }
            Some(ref value) => {
                instance.properties_mut().insert(key, value.clone());
            }
            None => {
                instance.properties_mut().remove(&key);
            }
        }

        applied_patch.changed_properties.insert(key, property_entry);
    }

    // A clear belongs to this operation, not every null currently in the tree. Remove
    // only its markers so later unrelated patches cannot reconnect a stale target, while
    // a deliberate marker-only patch can still reconnect a previously null property.
    if let Some(Variant::Attributes(attributes)) =
        instance.properties_mut().get_mut(&ustr("Attributes"))
    {
        let mut removed = false;
        for name in &explicit_null_refs {
            removed |= attributes
                .remove(format!("{REF_POINTER_ATTRIBUTE_PREFIX}{name}").as_str())
                .is_some();
        }
        if removed {
            applied_patch.changed_properties.insert(
                ustr("Attributes"),
                Some(Variant::Attributes(attributes.clone())),
            );
        }
    }
    defer_ref_properties(tree, patch.id, context, &explicit_null_refs);

    context.applied_patch_set.updated.push(applied_patch)
}

/// Calculates manually-specified Ref properties and marks them in the provided
/// `PatchApplyContext` to be rewritten at the end of the patch application
/// process.
///
/// Currently, this only uses attributes but it can easily handle rewriting
/// referents in other ways too!
fn defer_ref_properties(
    tree: &mut RojoTree,
    id: Ref,
    context: &mut PatchApplyContext,
    explicit_null_refs: &HashSet<Ustr>,
) {
    let instance = tree
        .get_instance(id)
        .expect("Instances should exist when calculating deferred refs");
    let attributes = match instance.properties().get(&ustr("Attributes")) {
        Some(Variant::Attributes(attrs)) => attrs,
        _ => return,
    };

    let mut attr_id = None;
    for (attr_name, attr_value) in attributes.iter() {
        if attr_name == REF_ID_ATTRIBUTE_NAME {
            if let Variant::String(specified_id) = attr_value {
                attr_id = Some(RojoRef::new(specified_id.clone()));
            } else if let Variant::BinaryString(specified_id) = attr_value {
                if let Ok(str) = std::str::from_utf8(specified_id.as_ref()) {
                    attr_id = Some(RojoRef::new(str.to_string()))
                } else {
                    log::error!("Specified IDs must be valid UTF-8 strings.")
                }
            } else {
                log::warn!(
                    "Attribute {attr_name} is of type {:?} when it was \
                    expected to be a String",
                    attr_value.ty()
                )
            }
        }
        if let Some(prop_name) = attr_name.strip_prefix(REF_POINTER_ATTRIBUTE_PREFIX) {
            // Only a null supplied by this operation overrides its target marker.
            // A marker-only update must still resolve a previously null property.
            if explicit_null_refs.contains(&ustr(prop_name)) {
                continue;
            }
            if let Variant::String(prop_value) = attr_value {
                context
                    .attribute_refs_to_rewrite
                    .entry(id)
                    .or_default()
                    .insert(ustr(prop_name), prop_value.clone());
            } else if let Variant::BinaryString(prop_value) = attr_value {
                if let Ok(str) = std::str::from_utf8(prop_value.as_ref()) {
                    context
                        .attribute_refs_to_rewrite
                        .entry(id)
                        .or_default()
                        .insert(ustr(prop_name), str.to_string());
                } else {
                    log::error!("IDs specified by referent property attributes must be valid UTF-8 strings.")
                }
            } else {
                log::warn!(
                    "Attribute {attr_name} is of type {:?} when it was \
                    expected to be a String",
                    attr_value.ty()
                )
            }
        }
    }
    if let Some(specified_id) = attr_id {
        tree.set_specified_id(id, specified_id);
    }
}

#[cfg(test)]
mod test {
    use super::*;

    use std::borrow::Cow;

    use rbx_dom_weak::{types::Variant, UstrMap};

    use super::super::PatchAdd;

    #[test]
    fn publishes_only_structural_metadata_while_retaining_save_bookkeeping() {
        for structural in [false, true] {
            let mut tree = RojoTree::new(InstanceSnapshot::new());
            let id = tree.get_root_id();
            let mut metadata = tree.get_metadata(id).unwrap().clone();
            metadata.source_transform = Some(crate::snapshot::SourceTransform {
                original: "return require(\"@target\")".into(),
                emitted: "return require(\"./Target\")".into(),
            });
            metadata
                .package_file_contents
                .insert("/project/Source".into(), Some(vec![1, 2, 3]));
            metadata.ignore_unknown_instances = structural;
            let applied = apply_patch_set(
                &mut tree,
                PatchSet {
                    updated_instances: vec![PatchUpdate {
                        id,
                        changed_name: None,
                        changed_class_name: None,
                        changed_parent: None,
                        changed_properties: UstrMap::from_iter([(
                            ustr("Source"),
                            Some(Variant::String("return require(\"./Target\")".into())),
                        )]),
                        changed_metadata: Some(metadata.clone()),
                    }],
                    ..PatchSet::new()
                },
            );
            assert_eq!(tree.get_metadata(id).unwrap(), &metadata);
            assert_eq!(applied.updated.len(), 1);
            assert_eq!(applied.updated[0].changed_metadata.is_some(), structural);
            assert!(applied.updated[0]
                .changed_properties
                .contains_key(&ustr("Source")));
        }
    }

    #[test]
    fn add_from_empty() {
        let _ = env_logger::try_init();

        let mut tree = RojoTree::new(InstanceSnapshot::new());

        let root_id = tree.get_root_id();

        let snapshot = InstanceSnapshot {
            snapshot_id: Ref::none(),
            source_identity: None,
            metadata: Default::default(),
            name: Cow::Borrowed("Foo"),
            class_name: ustr("Bar"),
            properties: UstrMap::from_iter([(ustr("Baz"), Variant::Int32(5))]),
            children: Vec::new(),
        };

        let patch_set = PatchSet {
            added_instances: vec![PatchAdd {
                parent_id: root_id,
                instance: snapshot.clone(),
            }],
            ..Default::default()
        };

        apply_patch_set(&mut tree, patch_set);

        let root_instance = tree.get_instance(root_id).unwrap();
        let child_id = root_instance.children()[0];
        let child_instance = tree.get_instance(child_id).unwrap();

        assert_eq!(child_instance.name(), &snapshot.name);
        assert_eq!(child_instance.class_name(), snapshot.class_name);
        assert_eq!(child_instance.properties(), &snapshot.properties);
        assert!(child_instance.children().is_empty());
    }

    /// The previous validation, which resolved the final parent of every instance.
    /// It is the oracle for the ancestry-scoped validation.
    fn validate_against_whole_tree(tree: &RojoTree, patch_set: &PatchSet) -> bool {
        let root = tree.get_root_id();
        let mut parents: HashMap<_, _> = tree
            .descendants(root)
            .map(|instance| (instance.id(), instance.parent()))
            .collect();
        let removed: HashSet<_> = patch_set.removed_instances.iter().copied().collect();
        if removed
            .iter()
            .any(|id| *id == root || !parents.contains_key(id))
        {
            return false;
        }
        let mut moved = HashSet::new();
        for update in &patch_set.updated_instances {
            if !parents.contains_key(&update.id) {
                return false;
            }
            if let Some(parent) = update.changed_parent {
                if update.id == root || !parents.contains_key(&parent) || !moved.insert(update.id) {
                    return false;
                }
                parents.insert(update.id, parent);
            }
        }
        let mut survives = HashMap::from([(root, true)]);
        for id in parents.keys().copied() {
            let mut path = Vec::new();
            let mut visiting = HashSet::new();
            let mut current = id;
            while !survives.contains_key(&current) {
                if !visiting.insert(current) {
                    return false;
                }
                path.push(current);
                current = parents[&current];
            }
            let mut alive = survives[&current];
            for node in path.into_iter().rev() {
                alive &= !removed.contains(&node);
                survives.insert(node, alive);
            }
        }
        patch_set
            .updated_instances
            .iter()
            .all(|update| survives[&update.id])
            && patch_set
                .added_instances
                .iter()
                .all(|addition| survives.get(&addition.parent_id) == Some(&true))
    }

    #[test]
    fn scoped_structural_validation_matches_whole_tree_validation() {
        // A small linear congruential generator keeps the cases reproducible.
        let mut state: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = |bound: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            ((state >> 33) as usize) % bound
        };
        let mut accepted = 0;
        let mut rejected = 0;
        for _ in 0..20_000 {
            let mut tree = RojoTree::new(InstanceSnapshot::new().name("Root"));
            let mut ids = vec![tree.get_root_id()];
            for index in 0..6 {
                let parent = ids[next(ids.len())];
                ids.push(
                    tree.insert_instance(
                        parent,
                        InstanceSnapshot::new().name(format!("Node{index}")),
                    ),
                );
            }
            let pick = |roll: usize| {
                if roll < ids.len() {
                    ids[roll]
                } else {
                    Ref::none()
                }
            };
            let mut patch = PatchSet::new();
            for _ in 0..next(4) {
                patch.updated_instances.push(PatchUpdate {
                    id: pick(next(ids.len() + 1)),
                    changed_name: None,
                    changed_class_name: None,
                    changed_parent: (next(4) != 0).then(|| pick(next(ids.len() + 1))),
                    changed_properties: UstrMap::default(),
                    changed_metadata: None,
                });
            }
            for _ in 0..next(3) {
                patch.removed_instances.push(pick(next(ids.len() + 1)));
            }
            for _ in 0..next(3) {
                patch.added_instances.push(PatchAdd {
                    parent_id: pick(next(ids.len() + 1)),
                    instance: InstanceSnapshot::new().name("Added"),
                });
            }
            let structural = !patch.removed_instances.is_empty()
                || patch
                    .updated_instances
                    .iter()
                    .any(|update| update.changed_parent.is_some());
            if !structural {
                continue;
            }
            let expected = validate_against_whole_tree(&tree, &patch);
            assert_eq!(
                validate_patch_set(&tree, &patch).is_ok(),
                expected,
                "{patch:?}"
            );
            if expected {
                accepted += 1;
            } else {
                rejected += 1;
            }
        }
        // Both outcomes must be exercised for the comparison to mean anything.
        assert!(
            accepted > 1_000 && rejected > 1_000,
            "{accepted} {rejected}"
        );
    }

    #[test]
    fn deep_batches_validate_siblings_and_removed_subtrees_correctly() {
        // Many updates under one deep chain share ancestry. Caching must neither
        // repeat those walks nor carry a removed ancestor's answer to survivors.
        let mut tree = RojoTree::new(InstanceSnapshot::new().name("Root"));
        let mut parent = tree.get_root_id();
        let mut chain = Vec::new();
        for depth in 0..400 {
            parent =
                tree.insert_instance(parent, InstanceSnapshot::new().name(format!("D{depth}")));
            chain.push(parent);
        }
        let leaves: Vec<_> = (0..400)
            .map(|index| {
                tree.insert_instance(parent, InstanceSnapshot::new().name(format!("L{index}")))
            })
            .collect();
        let update = |id| PatchUpdate {
            id,
            changed_name: None,
            changed_class_name: None,
            changed_parent: None,
            changed_properties: UstrMap::default(),
            changed_metadata: None,
        };
        let mut patch = PatchSet::new();
        patch.removed_instances.push(leaves[0]);
        patch.updated_instances = leaves[1..].iter().map(|&id| update(id)).collect();
        assert!(validate_patch_set(&tree, &patch).is_ok());
        assert_eq!(
            validate_patch_set(&tree, &patch).is_ok(),
            validate_against_whole_tree(&tree, &patch)
        );

        // Removing a middle ancestor removes every leaf, including the cached siblings.
        patch.removed_instances = vec![chain[200]];
        assert!(validate_patch_set(&tree, &patch).is_err());
        assert!(!validate_against_whole_tree(&tree, &patch));
    }

    #[test]
    fn ordinary_updates_validate_every_target_before_mutation() {
        let mut tree = RojoTree::new(InstanceSnapshot::new().name("Unchanged"));
        let root = tree.get_root_id();
        let update = |id| PatchUpdate {
            id,
            changed_name: Some("Changed".into()),
            changed_class_name: None,
            changed_parent: None,
            changed_properties: UstrMap::default(),
            changed_metadata: None,
        };
        let patch = PatchSet {
            updated_instances: vec![update(root), update(Ref::none())],
            ..PatchSet::new()
        };
        assert!(try_apply_patch_set(&mut tree, patch).is_err());
        assert_eq!(tree.root().name(), "Unchanged");
    }

    #[test]
    fn ordinary_additions_reject_missing_parents_before_mutation() {
        let mut tree = RojoTree::new(InstanceSnapshot::new());
        let root = tree.get_root_id();
        let patch = PatchSet {
            added_instances: vec![
                PatchAdd {
                    parent_id: root,
                    instance: InstanceSnapshot::new().name("Valid"),
                },
                PatchAdd {
                    parent_id: Ref::none(),
                    instance: InstanceSnapshot::new().name("Invalid"),
                },
            ],
            ..PatchSet::new()
        };
        assert!(try_apply_patch_set(&mut tree, patch).is_err());
        assert!(tree.root().children().is_empty());
    }

    #[test]
    fn explicit_null_ref_overrides_stale_target_marker_during_patch_application() {
        use rbx_dom_weak::types::Attributes;

        for root_owner in [false, true] {
            for explicit_null in [false, true] {
                for binary_marker in [false, true] {
                    let mut tree = RojoTree::new(InstanceSnapshot::new().name("Root"));
                    let root = tree.get_root_id();
                    let owner = if root_owner {
                        root
                    } else {
                        tree.insert_instance(root, InstanceSnapshot::new().name("Owner"))
                    };
                    let target = tree.insert_instance(root, InstanceSnapshot::new().name("Target"));
                    tree.set_specified_id(target, RojoRef::new("target".into()));
                    let mut attributes = Attributes::new();
                    attributes.insert(
                        format!("{REF_POINTER_ATTRIBUTE_PREFIX}Value"),
                        if binary_marker {
                            Variant::BinaryString(b"target".to_vec().into())
                        } else {
                            Variant::String("target".into())
                        },
                    );
                    let mut changed_properties = UstrMap::from_iter([(
                        ustr("Attributes"),
                        Some(Variant::Attributes(attributes)),
                    )]);
                    if explicit_null {
                        changed_properties.insert(ustr("Value"), Some(Variant::Ref(Ref::none())));
                    }
                    apply_patch_set(
                        &mut tree,
                        PatchSet {
                            updated_instances: vec![PatchUpdate {
                                id: owner,
                                changed_name: None,
                                changed_class_name: None,
                                changed_parent: None,
                                changed_properties,
                                changed_metadata: None,
                            }],
                            ..PatchSet::new()
                        },
                    );
                    assert_eq!(
                        tree.get_instance(owner)
                            .unwrap()
                            .properties()
                            .get(&ustr("Value")),
                        Some(&Variant::Ref(if explicit_null {
                            Ref::none()
                        } else {
                            target
                        }))
                    );
                    let applied = apply_patch_set(
                        &mut tree,
                        PatchSet {
                            updated_instances: vec![PatchUpdate {
                                id: owner,
                                changed_name: Some("Renamed".into()),
                                changed_class_name: None,
                                changed_parent: None,
                                changed_properties: UstrMap::default(),
                                changed_metadata: None,
                            }],
                            ..PatchSet::new()
                        },
                    );
                    assert!(applied
                        .updated
                        .iter()
                        .all(|update| !update.changed_properties.contains_key(&ustr("Value"))));
                    assert_eq!(
                        tree.get_instance(owner)
                            .unwrap()
                            .properties()
                            .get(&ustr("Value")),
                        Some(&Variant::Ref(if explicit_null {
                            Ref::none()
                        } else {
                            target
                        }))
                    );
                }
            }
        }
    }

    #[test]
    fn repeated_owner_ref_updates_respect_clear_and_marker_order() {
        use rbx_dom_weak::types::Attributes;

        for root_owner in [false, true] {
            for binary_marker in [false, true] {
                for clear_first in [false, true] {
                    let mut tree = RojoTree::new(InstanceSnapshot::new().name("Root"));
                    let root = tree.get_root_id();
                    let owner = if root_owner {
                        root
                    } else {
                        tree.insert_instance(root, InstanceSnapshot::new().name("Owner"))
                    };
                    let earlier_target =
                        tree.insert_instance(root, InstanceSnapshot::new().name("EarlierTarget"));
                    let target = tree.insert_instance(root, InstanceSnapshot::new().name("Target"));
                    tree.set_specified_id(earlier_target, RojoRef::new("earlier-target".into()));
                    tree.set_specified_id(target, RojoRef::new("target".into()));
                    let marker = |value: &str| {
                        if binary_marker {
                            Variant::BinaryString(value.as_bytes().to_vec().into())
                        } else {
                            Variant::String(value.into())
                        }
                    };
                    let mut first_attributes = Attributes::new();
                    first_attributes.insert(
                        format!("{REF_POINTER_ATTRIBUTE_PREFIX}Value"),
                        marker("earlier-target"),
                    );
                    first_attributes.insert(
                        format!("{REF_POINTER_ATTRIBUTE_PREFIX}Other"),
                        marker("target"),
                    );
                    let mut last_attributes = Attributes::new();
                    last_attributes.insert(
                        format!("{REF_POINTER_ATTRIBUTE_PREFIX}Value"),
                        marker("target"),
                    );
                    tree.get_instance_mut(owner)
                        .unwrap()
                        .properties_mut()
                        .extend([
                            (
                                ustr("Attributes"),
                                Variant::Attributes(last_attributes.clone()),
                            ),
                            (ustr("Other"), Variant::Ref(Ref::none())),
                            (ustr("Value"), Variant::Ref(target)),
                        ]);
                    let clear =
                        UstrMap::from_iter([(ustr("Value"), Some(Variant::Ref(Ref::none())))]);
                    let first_marker = UstrMap::from_iter([(
                        ustr("Attributes"),
                        Some(Variant::Attributes(first_attributes)),
                    )]);
                    let last_marker = UstrMap::from_iter([(
                        ustr("Attributes"),
                        Some(Variant::Attributes(last_attributes.clone())),
                    )]);
                    let mut expected_properties = if clear_first {
                        vec![clear, first_marker, last_marker]
                    } else {
                        vec![first_marker, last_marker, clear]
                    };
                    let updated_instances = expected_properties
                        .iter()
                        .map(|changed_properties| PatchUpdate {
                            id: owner,
                            changed_name: None,
                            changed_class_name: None,
                            changed_parent: None,
                            changed_properties: changed_properties.clone(),
                            changed_metadata: None,
                        })
                        .collect();
                    let clear_index = if clear_first { 0 } else { 2 };
                    expected_properties[clear_index].insert(
                        ustr("Attributes"),
                        Some(Variant::Attributes(Attributes::new())),
                    );
                    let applied = apply_patch_set(
                        &mut tree,
                        PatchSet {
                            updated_instances,
                            ..PatchSet::new()
                        },
                    );
                    let expected_attributes = if clear_first {
                        last_attributes
                    } else {
                        Attributes::new()
                    };
                    let properties = tree.get_instance(owner).unwrap().properties().clone();
                    assert_eq!(
                        properties.get(&ustr("Value")),
                        Some(&Variant::Ref(if clear_first { target } else { Ref::none() })),
                        "root owner {root_owner}, binary marker {binary_marker}, clear first {clear_first}"
                    );
                    // Other's marker was removed by the second attribute update, so its
                    // earlier queued rewrite must survive cancellation of Value's targets.
                    assert_eq!(properties.get(&ustr("Other")), Some(&Variant::Ref(target)));
                    assert_eq!(
                        properties.get(&ustr("Attributes")),
                        Some(&Variant::Attributes(expected_attributes))
                    );
                    assert!(applied.added.is_empty());
                    assert!(applied.removed.is_empty());
                    assert_eq!(applied.updated.len(), expected_properties.len());
                    for (update, expected) in applied.updated.iter().zip(expected_properties) {
                        assert_eq!(update.id, owner);
                        assert_eq!(update.changed_properties, expected);
                        assert!(update.changed_name.is_none());
                        assert!(update.changed_class_name.is_none());
                        assert!(update.changed_parent.is_none());
                        assert!(update.changed_metadata.is_none());
                    }
                }
            }
        }
    }

    #[test]
    fn clearing_one_ref_preserves_other_queued_target_order() {
        use rbx_dom_weak::types::Attributes;

        for root_owner in [false, true] {
            for binary_marker in [false, true] {
                for repeat_first in [false, true] {
                    let mut tree = RojoTree::new(InstanceSnapshot::new().name("Root"));
                    let root = tree.get_root_id();
                    let owner = if root_owner {
                        root
                    } else {
                        tree.insert_instance(root, InstanceSnapshot::new().name("Owner"))
                    };
                    let first = tree.insert_instance(root, InstanceSnapshot::new().name("First"));
                    let last = tree.insert_instance(root, InstanceSnapshot::new().name("Last"));
                    tree.set_specified_id(first, RojoRef::new("first".into()));
                    tree.set_specified_id(last, RojoRef::new("last".into()));
                    let attributes = |entries: &[(&str, &str)]| {
                        let mut attributes = Attributes::new();
                        for (property, target) in entries {
                            attributes.insert(
                                format!("{REF_POINTER_ATTRIBUTE_PREFIX}{property}"),
                                if binary_marker {
                                    Variant::BinaryString(target.as_bytes().to_vec().into())
                                } else {
                                    Variant::String((*target).into())
                                },
                            );
                        }
                        attributes
                    };
                    let initial = attributes(&[("Value", "first"), ("ZOther", "first")]);
                    let second_attributes = attributes(&[("ZOther", "last")]);
                    let final_attributes = if repeat_first {
                        attributes(&[("ZOther", "first")])
                    } else {
                        second_attributes.clone()
                    };
                    let mut updates = vec![
                        UstrMap::from_iter([(
                            ustr("Attributes"),
                            Some(Variant::Attributes(initial)),
                        )]),
                        UstrMap::from_iter([(
                            ustr("Attributes"),
                            Some(Variant::Attributes(second_attributes)),
                        )]),
                    ];
                    if repeat_first {
                        updates.push(UstrMap::from_iter([(
                            ustr("Attributes"),
                            Some(Variant::Attributes(final_attributes.clone())),
                        )]));
                    }
                    updates.push(UstrMap::from_iter([(
                        ustr("Value"),
                        Some(Variant::Ref(Ref::none())),
                    )]));
                    apply_patch_set(
                        &mut tree,
                        PatchSet {
                            updated_instances: updates
                                .into_iter()
                                .map(|changed_properties| PatchUpdate {
                                    id: owner,
                                    changed_name: None,
                                    changed_class_name: None,
                                    changed_parent: None,
                                    changed_properties,
                                    changed_metadata: None,
                                })
                                .collect(),
                            ..PatchSet::new()
                        },
                    );
                    let properties = tree.get_instance(owner).unwrap().properties().clone();
                    assert_eq!(
                        properties.get(&ustr("Value")),
                        Some(&Variant::Ref(Ref::none()))
                    );
                    assert_eq!(
                        properties.get(&ustr("ZOther")),
                        Some(&Variant::Ref(if repeat_first { first } else { last })),
                        "owner {root_owner}, binary {binary_marker}, repeat {repeat_first}"
                    );
                    assert_eq!(
                        properties.get(&ustr("Attributes")),
                        Some(&Variant::Attributes(final_attributes))
                    );
                }
            }
        }
    }

    #[test]
    fn marker_only_patch_resolves_preexisting_null_ref() {
        use rbx_dom_weak::types::Attributes;

        for root_owner in [false, true] {
            for binary_marker in [false, true] {
                let mut tree = RojoTree::new(InstanceSnapshot::new().name("Root"));
                let root = tree.get_root_id();
                let owner = if root_owner {
                    root
                } else {
                    tree.insert_instance(root, InstanceSnapshot::new().name("Owner"))
                };
                tree.get_instance_mut(owner)
                    .unwrap()
                    .properties_mut()
                    .insert(ustr("Value"), Variant::Ref(Ref::none()));
                let target = tree.insert_instance(root, InstanceSnapshot::new().name("Target"));
                tree.set_specified_id(target, RojoRef::new("target".into()));
                let mut attributes = Attributes::new();
                attributes.insert(
                    format!("{REF_POINTER_ATTRIBUTE_PREFIX}Value"),
                    if binary_marker {
                        Variant::BinaryString(b"target".to_vec().into())
                    } else {
                        Variant::String("target".into())
                    },
                );
                apply_patch_set(
                    &mut tree,
                    PatchSet {
                        updated_instances: vec![PatchUpdate {
                            id: owner,
                            changed_name: None,
                            changed_class_name: None,
                            changed_parent: None,
                            changed_properties: UstrMap::from_iter([(
                                ustr("Attributes"),
                                Some(Variant::Attributes(attributes)),
                            )]),
                            changed_metadata: None,
                        }],
                        ..PatchSet::new()
                    },
                );
                assert_eq!(
                    tree.get_instance(owner)
                        .unwrap()
                        .properties()
                        .get(&ustr("Value")),
                    Some(&Variant::Ref(target)),
                    "root owner {root_owner}, binary marker {binary_marker}"
                );
            }
        }
    }

    #[test]
    fn update_existing() {
        let _ = env_logger::try_init();

        let mut tree = RojoTree::new(
            InstanceSnapshot::new()
                .class_name("OldClassName")
                .name("OldName")
                .property("Foo", 7i32)
                .property("Bar", 3i32)
                .property("Unchanged", -5i32),
        );

        let root_id = tree.get_root_id();

        let patch = PatchUpdate {
            id: root_id,
            changed_name: Some("Foo".to_owned()),
            changed_class_name: Some(ustr("NewClassName")),
            changed_parent: None,
            changed_properties: UstrMap::from_iter([
                // The value of Foo has changed
                (ustr("Foo"), Some(Variant::Int32(8))),
                // Bar has been deleted
                (ustr("Bar"), None),
                // Baz has been added
                (ustr("Baz"), Some(Variant::Int32(10))),
            ]),
            changed_metadata: None,
        };

        let patch_set = PatchSet {
            updated_instances: vec![patch],
            ..Default::default()
        };

        apply_patch_set(&mut tree, patch_set);

        let expected_properties = UstrMap::from_iter([
            (ustr("Foo"), Variant::Int32(8)),
            (ustr("Baz"), Variant::Int32(10)),
            (ustr("Unchanged"), Variant::Int32(-5)),
        ]);

        let root_instance = tree.get_instance(root_id).unwrap();
        assert_eq!(root_instance.name(), "Foo");
        assert_eq!(root_instance.class_name(), "NewClassName");
        assert_eq!(root_instance.properties(), &expected_properties);
    }
}
