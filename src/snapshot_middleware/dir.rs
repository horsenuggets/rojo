use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use memofs::{DirEntry, IoResultExt as _, Vfs};
use rayon::prelude::*;
use rbx_dom_weak::{types::Ref, Ustr};

use crate::{
    snapshot::{
        is_path_ignored, InstanceContext, InstanceMetadata, InstanceSnapshot, InstanceWithMeta,
        InstigatingSource,
    },
    syncback::{
        directory_middleware_for_instance, extension_for_middleware, filter_properties,
        free_child_stem, hash_json_instance, instances_as_directories, is_valid_path,
        rojo_id_attribute, sibling_number, sibling_order_key, unique_child_stems, FsSnapshot,
        SyncbackReturn, SyncbackSnapshot,
    },
};

use super::{
    meta_file::{
        child_file_source, serialize_values, ChildSource, DirectoryMetadata, InlineInstance,
    },
    snapshot_from_vfs, Middleware,
};

const EMPTY_DIR_KEEP_NAME: &str = ".gitkeep";

pub fn snapshot_dir(
    context: &InstanceContext,
    vfs: &Vfs,
    path: &Path,
    name: &str,
    entries: Option<Vec<DirEntry>>,
) -> anyhow::Result<Option<InstanceSnapshot>> {
    let mut snapshot = match snapshot_dir_no_meta(context, vfs, path, name, entries)? {
        Some(snapshot) => snapshot,
        None => return Ok(None),
    };

    DirectoryMetadata::read_and_apply_all(vfs, path, &mut snapshot)?;

    Ok(Some(snapshot))
}

/// Snapshot a directory without applying meta files; useful for if the
/// directory's ClassName will change before metadata should be applied. For
/// example, this can happen if the directory contains an `init.client.lua`
/// file.
pub fn snapshot_dir_no_meta(
    context: &InstanceContext,
    vfs: &Vfs,
    path: &Path,
    name: &str,
    entries: Option<Vec<DirEntry>>,
) -> anyhow::Result<Option<InstanceSnapshot>> {
    let normalized_path = vfs.canonicalize(path)?;
    let mut context = context.clone();
    let active_directories = context
        .active_directories
        .get_or_insert_with(|| Arc::new(Vec::new()));
    if active_directories.contains(&normalized_path) {
        anyhow::bail!(
            "Directory dependency cycle includes \"{}\".",
            path.display()
        );
    }
    Arc::make_mut(active_directories).push(normalized_path.clone());

    let entries = match entries {
        // A shallow read only wants this directory's own metadata.
        _ if context.shallow => Vec::new(),
        Some(entries) => entries,
        None => vfs.read_dir(path)?.collect::<std::io::Result<Vec<_>>>()?,
    };
    let mut entries: Vec<_> = entries
        .into_iter()
        .filter(|child| !is_path_ignored(&context.path_ignore_rules, child.path()))
        .collect();
    // Restore the original order of duplicate-named siblings, which syncback
    // numbers `.__2`, `.__3`, ... and a plain listing puts `.__10` before `.__2`.
    // Legacy `~N` exports retain the same numeric ordering.
    entries.sort_by_cached_key(|entry| {
        let name = entry
            .path()
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (base, suffix) = sibling_order_key(&name);
        (base.into_owned(), suffix)
    });
    let snapshot_child = |entry: &DirEntry| snapshot_from_vfs(&context, vfs, entry.path());
    // Preserve filesystem ordering, including which error is reported first.
    // Small directories keep the original short-circuiting traversal.
    let children: Vec<_> = if entries.len() >= 8 && rayon::current_num_threads() > 1 {
        entries
            .par_iter()
            .map(snapshot_child)
            .collect::<Vec<_>>()
            .into_iter()
            .collect::<anyhow::Result<_>>()?
    } else {
        entries
            .iter()
            .map(snapshot_child)
            .collect::<anyhow::Result<_>>()?
    };
    let numbered_children = entries
        .iter()
        .zip(children)
        .filter_map(|(entry, child)| {
            let file_name = entry.path().file_name()?.to_string_lossy();
            let child = child?;
            let number = sibling_number(&file_name, &child.name, &child.class_name);
            Some((number, child))
        })
        .collect();
    let snapshot_children = order_duplicate_siblings(numbered_children);

    // Init files that don't exist yet are not listed. Change processing walks up
    // from an unknown path to the nearest tracked ancestor, so creating one still
    // resnapshots this directory, and every listed path costs memory for each
    // directory in the tree.
    let relevant_paths = vec![normalized_path.clone()];

    let snapshot = InstanceSnapshot::new()
        .name(name)
        .class_name("Folder")
        .children(snapshot_children)
        .metadata(
            InstanceMetadata::new()
                .instigating_source(path)
                .relevant_paths(relevant_paths)
                .context(&context),
        );

    Ok(Some(snapshot))
}

/// Puts children that share a name back in the order syncback numbered them, given
/// each child with the `.__N` or legacy `~N` number from its file name (1 when absent).
///
/// Sorting directory entries by their sibling order key keeps `Twin.__2.luau`
/// after `Twin.luau`, but not when siblings are written differently. `Twin.__2/`
/// has a key before `Twin.luau`, which would reverse them. Only same-named children
/// move, and each group keeps its positions. Syncback numbers names regardless of
/// case, so they're grouped the same way.
fn order_duplicate_siblings(children: Vec<(u64, InstanceSnapshot)>) -> Vec<InstanceSnapshot> {
    let mut groups: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, (_, child)) in children.iter().enumerate() {
        groups
            .entry(child.name.to_lowercase())
            .or_default()
            .push(index);
    }

    let mut slots: Vec<_> = children.into_iter().map(Some).collect();
    for positions in groups.values().filter(|positions| positions.len() > 1) {
        let mut members: Vec<_> = positions
            .iter()
            .map(|index| slots[*index].take().unwrap())
            .collect();
        members.sort_by_key(|(number, _)| *number);
        for (index, member) in positions.iter().zip(members) {
            slots[*index] = Some(member);
        }
    }
    slots.into_iter().map(|slot| slot.unwrap().1).collect()
}

pub fn syncback_dir<'sync>(
    snapshot: &SyncbackSnapshot<'sync>,
) -> anyhow::Result<SyncbackReturn<'sync>> {
    let (meta_path, _) = super::meta_file::metadata_write_path(
        snapshot.vfs(),
        &snapshot.path.join("init.meta.json"),
    )?;
    let new_inst = snapshot.new_inst();

    let mut meta = DirectoryMetadata::from_syncback_snapshot(snapshot, snapshot.path.clone())?;
    let owns_instance_values = meta.is_some();
    // Inline children only exist in the metadata, so they need a file to land in.
    let inline = meta.is_some() && should_inline(snapshot);
    let mut dir_syncback = if inline {
        syncback_dir_inline(snapshot)
    } else {
        syncback_dir_no_meta(snapshot)?
    };

    let is_file = |path: &Path| -> anyhow::Result<bool> {
        Ok(snapshot
            .vfs()
            .metadata(path)
            .with_not_found()?
            .is_some_and(|metadata| metadata.is_file()))
    };
    let jsonc_path = snapshot.path.join("init.meta.jsonc");
    let was_inline = has_inline_children(snapshot);

    if !owns_instance_values {
        meta = project_root_child_order(snapshot, &dir_syncback)?;
    } else if !inline {
        // Read the persisted owner, since ignored trees may be absent from the old tree.
        if let Some(contents) = snapshot.vfs().read(&meta_path).with_not_found()? {
            let existing = DirectoryMetadata::from_slice(&contents, meta_path.clone())?;
            validate_inline_materialization(snapshot, &dir_syncback, &existing.children)?;
        }
    }
    let mut wrote_meta = false;
    if let Some(meta) = &mut meta {
        if owns_instance_values && new_inst.class != "Folder" {
            meta.class_name = Some(new_inst.class);
        }
        if inline {
            meta.children = inline_children(
                snapshot,
                snapshot.new,
                snapshot
                    .old
                    .or_else(|| materialized_inline_source(snapshot)),
            );
            if snapshot.is_scoped() {
                meta.child_order = scoped_inline_child_order(snapshot);
            }
        }

        // Metadata that used to hold inline children is rewritten even when it
        // ends up empty, or the removed children would load again from it. So
        // is any metadata file that already exists, or the values it held, like
        // the last attribute removed from a folder, would load again. Emptying
        // it in place also keeps the edit to one file, which two-way sync needs.
        // A file whose inline children are moving out is removed below instead.
        let leaving_inline = !inline && was_inline;
        if !meta.is_empty() || (inline && was_inline) || (!leaving_inline && is_file(&meta_path)?) {
            let contents = crate::json::to_vec_pretty(&meta)
                .context("could not serialize new init.meta.json")?;
            // A fresh relayout removes the old directory before writing, including
            // metadata whose serialized bytes happen to be unchanged.
            if snapshot.metadata_source.is_some()
                || snapshot.vfs().read(&meta_path).with_not_found()?.as_deref() != Some(&contents)
            {
                dir_syncback.fs_snapshot.add_file(&meta_path, contents);
            }
            wrote_meta = true;
        }
    }

    let metadata_empty = meta
        .as_ref()
        .map(DirectoryMetadata::is_empty)
        .unwrap_or_default();

    // Children that were stored inline are now written as their own files, so
    // the old entries must not survive to load a second copy of each of them.
    if !inline && was_inline {
        let mut stale = Vec::new();
        if meta_path != jsonc_path {
            stale.push(jsonc_path);
        }
        if metadata_empty {
            stale.push(meta_path);
        }
        for path in stale {
            if is_file(&path)? {
                dir_syncback.fs_snapshot.remove_file(path);
            }
        }
    }

    if new_inst.children().is_empty() && metadata_empty && !wrote_meta {
        dir_syncback
            .fs_snapshot
            .add_file(snapshot.path.join(EMPTY_DIR_KEEP_NAME), Vec::new())
    }

    Ok(dir_syncback)
}

/// Project values stay in their declaration; physical ordering belongs to the directory.
/// Validate actual allocated outputs before removing the only owner of inline children.
pub(super) fn project_root_child_order(
    snapshot: &SyncbackSnapshot,
    output: &SyncbackReturn,
) -> anyhow::Result<Option<DirectoryMetadata>> {
    if snapshot.is_scoped() {
        return Ok(None);
    }
    let mut existing = false;
    for extension in ["json", "jsonc"] {
        existing |= snapshot
            .vfs()
            .read(snapshot.path.join(format!("init.meta.{extension}")))
            .with_not_found()?
            .is_some();
    }
    let order = file_child_order(snapshot, output)?;
    if file_child_order_is_default(
        snapshot,
        &output
            .children
            .iter()
            .map(|child| child.new)
            .zip(order.iter().cloned())
            .collect::<Vec<_>>(),
    ) && !existing
    {
        return Ok(None);
    }
    let mut ordering = DirectoryMetadata::from_child_order(snapshot, order)?;
    validate_inline_materialization(snapshot, output, &ordering.children)?;
    ordering.children.clear();
    Ok(Some(ordering))
}

/// Validate allocated outputs before rewriting the only persisted owner of inline children.
fn validate_inline_materialization(
    snapshot: &SyncbackSnapshot,
    output: &SyncbackReturn,
    children: &[InlineInstance],
) -> anyhow::Result<()> {
    if children.is_empty() {
        return Ok(());
    }
    // Excluded descendants may already be absent from the projected old tree.
    let parent = snapshot.get_new_inst_path(snapshot.new);
    let ignored_inline_tree = children.iter().any(|child| {
        let name = child.name.as_deref().unwrap_or(child.class_name.as_str());
        let path = if parent.is_empty() {
            name.to_owned()
        } else {
            format!("{parent}/{name}")
        };
        snapshot.ignore_tree().is_some_and(|ignored| {
            ignored
                .iter()
                .any(|tree| path.starts_with(tree) || tree.starts_with(&format!("{path}/")))
        })
    });
    if ignored_inline_tree || materialization_blocked_by_ignore_paths(snapshot, output)? {
        return Err(crate::syncback::IgnoreConflict(
            "Cannot materialize inline children across ignored paths or trees".into(),
        )
        .into());
    }
    Ok(())
}

fn materialization_blocked_by_ignore_paths(
    snapshot: &SyncbackSnapshot,
    output: &SyncbackReturn,
) -> anyhow::Result<bool> {
    let Some(rules) = &snapshot.project().syncback_rules else {
        return Ok(false);
    };
    let globs = Some(rules.compile_globs()?);
    let base = snapshot.project().folder_location();
    let allowed = |path: &Path| is_valid_path(&globs, base, path);
    if !allowed(&snapshot.path.join("init.meta.json"))
        || !allowed(&snapshot.path.join("init.meta.jsonc"))
    {
        return Ok(true);
    }
    // Middleware staging bypasses the traversal's ignoreTrees check. Validate incoming
    // logical paths too, including descendants absorbed by an inline or model carrier.
    if !rules.ignore_trees.is_empty() {
        let mut incoming: Vec<_> = output.children.iter().map(|child| child.new).collect();
        while let Some(referent) = incoming.pop() {
            let path = snapshot.get_new_inst_path(referent);
            if rules
                .ignore_trees
                .iter()
                .any(|ignored| path.starts_with(ignored.as_str()))
            {
                return Ok(true);
            }
            incoming.extend(snapshot.get_new_instance(referent).unwrap().children());
        }
    }
    let mut pending: Vec<_> = output
        .children
        .iter()
        .map(|child| SyncbackSnapshot {
            data: child.data,
            old: child.old,
            metadata_source: child.metadata_source,
            new: child.new,
            path: child.path.clone(),
            middleware: child.middleware,
        })
        .collect();
    while let Some(child) = pending.pop() {
        if !allowed(&child.path) {
            return Ok(true);
        }
        let staged = crate::syncback::get_best_middleware(&child)
            .syncback(&child)
            .map_err(|error| {
                crate::syncback::IgnoreConflict(format!(
                    "Cannot validate inline materialization at {}. {error:#}",
                    child.path.display()
                ))
            })?;
        if staged
            .fs_snapshot
            .added_paths()
            .iter()
            .any(|path| !allowed(path))
        {
            return Ok(true);
        }
        pending.extend(staged.children);
    }
    Ok(false)
}

/// Raw inline indices change when their serialized array is rewritten. Keep surviving
/// inline slots among physical siblings, then fill them in incoming inline order.
fn scoped_inline_child_order(snapshot: &SyncbackSnapshot) -> Vec<ChildSource> {
    let old_children: Vec<_> = snapshot
        .old_inst()
        .into_iter()
        .flat_map(|old| old.children().to_vec())
        .filter_map(|child| snapshot.get_old_instance(child))
        .collect();
    let old_inline: Vec<_> = old_children
        .iter()
        .copied()
        .filter(|child| child.metadata().instigating_source.is_none())
        .collect();
    let surviving: HashSet<_> =
        pair_children(snapshot, snapshot.new_inst().children(), &old_inline)
            .into_iter()
            .flatten()
            .map(|child| child.id())
            .collect();
    let mut next_inline = 0;
    let mut order = Vec::new();
    for child in old_children {
        if child.metadata().instigating_source.is_none() {
            if surviving.contains(&child.id()) {
                order.push(ChildSource::Inline {
                    inline: next_inline,
                });
                next_inline += 1;
            }
        } else if let Some(source) = child_file_source(child.metadata(), &snapshot.path) {
            order.push(source);
        }
    }
    order.extend(
        (next_inline..snapshot.new_inst().children().len())
            .map(|inline| ChildSource::Inline { inline }),
    );
    order
}

/// Describes the same child sources the directory writer allocates, in native
/// order. Initializer directories use this too, but never inline their children.
/// Reusing the writer keeps suffixes, sanitized names and retained paths aligned.
pub(super) fn child_order_for_syncback(
    snapshot: &SyncbackSnapshot,
) -> anyhow::Result<Vec<ChildSource>> {
    if crate::syncback::get_best_middleware(snapshot) == Middleware::Dir && should_inline(snapshot)
    {
        return Ok((0..snapshot.new_inst().children().len())
            .map(|inline| ChildSource::Inline { inline })
            .collect());
    }
    let output = syncback_dir_no_meta(snapshot)?;
    file_child_order(snapshot, &output)
}

fn file_child_order_is_default(snapshot: &SyncbackSnapshot, order: &[(Ref, ChildSource)]) -> bool {
    if order.len() < 2 {
        return true;
    }
    default_file_child_order(snapshot, order)
        .into_iter()
        .eq(order.iter().map(|(referent, _)| *referent))
}

fn default_file_child_order(snapshot: &SyncbackSnapshot, order: &[(Ref, ChildSource)]) -> Vec<Ref> {
    let mut children: Vec<_> = order
        .iter()
        .map(|(referent, source)| {
            let instance = snapshot.get_new_instance(*referent).unwrap();
            let mut child = InstanceSnapshot::new()
                .name(instance.name.clone())
                .class_name(instance.class);
            child.snapshot_id = *referent;
            let ChildSource::File { file } = source else {
                unreachable!("Physical ordering only contains file selectors");
            };
            (file.clone(), child)
        })
        .collect();
    children.sort_by_cached_key(|(filename, _)| {
        let (base, suffix) = sibling_order_key(filename);
        (base.into_owned(), suffix)
    });
    let children = order_duplicate_siblings(
        children
            .into_iter()
            .map(|(filename, child)| {
                (
                    sibling_number(&filename, &child.name, &child.class_name),
                    child,
                )
            })
            .collect(),
    );
    children
        .into_iter()
        .map(|child| child.snapshot_id)
        .collect()
}

fn file_child_order(
    snapshot: &SyncbackSnapshot,
    output: &SyncbackReturn,
) -> anyhow::Result<Vec<ChildSource>> {
    output
        .children
        .iter()
        .map(|child| {
            if let Some(source) = child
                .old_inst()
                .filter(|old| old.metadata().middleware == Some(Middleware::Project))
                .and_then(|old| child_file_source(old.metadata(), &snapshot.path))
            {
                return Ok(source);
            }
            // Package mounts may point outside this directory. Keep their allocated
            // physical entry rather than deriving a selector from a logical name.
            direct_child_source(&snapshot.path, &child.path)
        })
        .collect()
}

fn direct_child_source(parent: &Path, path: &Path) -> anyhow::Result<ChildSource> {
    anyhow::ensure!(
        path.parent() == Some(parent),
        "Directory child source must be a direct relative filename"
    );
    let file = path
        .strip_prefix(parent)?
        .to_str()
        .context("Directory child source is not valid UTF-8")?
        .to_owned();
    Ok(ChildSource::File { file })
}

/// Only live directory outputs retain an intent. Child middleware can still change
/// physical filenames during traversal, so no speculative serialization is needed.
pub(crate) struct DirectoryChildOrder<'sync> {
    snapshot: SyncbackSnapshot<'sync>,
    children: Vec<(Ref, ChildSource)>,
    retained_projects: HashSet<Ref>,
}

impl<'sync> DirectoryChildOrder<'sync> {
    pub(crate) fn new(
        snapshot: &SyncbackSnapshot<'sync>,
        output: &SyncbackReturn<'sync>,
    ) -> anyhow::Result<Option<Self>> {
        // Empty outputs include wholly inline metadata arrays. Scoped ordering has
        // its own file/inline-slot semantics and never participates in this pass.
        if snapshot.is_scoped() || output.children.is_empty() {
            return Ok(None);
        }
        let children = output
            .children
            .iter()
            .map(|child| child.new)
            .zip(file_child_order(snapshot, output)?)
            .collect();
        let retained_projects = output
            .children
            .iter()
            .filter(|child| {
                child
                    .old_inst()
                    .is_some_and(|old| old.metadata().middleware == Some(Middleware::Project))
            })
            .map(|child| child.new)
            .collect();
        Ok(Some(Self {
            snapshot: snapshot.clone(),
            children,
            retained_projects,
        }))
    }

    pub(crate) fn owner(&self) -> Ref {
        self.snapshot.new
    }

    /// Required initial ordering must survive the merge filter even if no child
    /// changes filename. Only excluded staged sidecars need retained-order discovery.
    pub(crate) fn validate_staged(
        &self,
        staged: &FsSnapshot,
        allowed: impl Fn(&Path) -> bool,
    ) -> anyhow::Result<()> {
        let Some(excluded) = staged.added_files().into_iter().find(|path| {
            path.parent() == Some(self.snapshot.path.as_path())
                && path
                    .file_name()
                    .is_some_and(|name| name == "init.meta.json" || name == "init.meta.jsonc")
                && !allowed(path)
        }) else {
            return Ok(());
        };

        // An excluded rewrite leaves the old override active, even when the requested
        // order is the filesystem default. Reuse the reader's exact selector semantics
        // over the planned discovery entries, so missing selectors and new files behave
        // just as they will on the next build. Unrelated metadata values have no vote.
        let sources: HashMap<_, _> = self.children.iter().cloned().collect();
        let mut retained: Vec<_> = default_file_child_order(&self.snapshot, &self.children)
            .into_iter()
            .map(|id| sources[&id].clone())
            .collect();
        let changes = staged.file_changes();
        for extension in ["json", "jsonc"] {
            let path = self.snapshot.path.join(format!("init.meta.{extension}"));
            let change = allowed(&path)
                .then(|| changes.iter().find(|(candidate, _)| *candidate == path))
                .flatten();
            let bytes = match change {
                Some((_, Some(bytes))) => Some(bytes.to_vec()),
                Some((_, None)) => None,
                None => self
                    .snapshot
                    .vfs()
                    .read(&path)
                    .with_not_found()?
                    .map(|bytes| bytes.as_ref().clone()),
            };
            if let Some(bytes) = bytes {
                retained = DirectoryMetadata::from_slice(&bytes, path)?.order_sources(retained);
            }
        }
        if !retained
            .iter()
            .eq(self.children.iter().map(|(_, source)| source))
        {
            return Err(crate::syncback::IgnoreConflict(format!(
                "Cannot exclude required directory child order metadata at {}",
                excluded.display()
            ))
            .into());
        }
        Ok(())
    }

    /// Reuse the actual staged metadata, not a reconstruction from the old tree.
    /// The common case exits before metadata lookup, reads, parsing or serialization.
    pub(crate) fn finalize(
        &self,
        completed: &HashMap<Ref, PathBuf>,
        staged: &FsSnapshot,
    ) -> anyhow::Result<Option<(PathBuf, Vec<u8>)>> {
        let order = self
            .children
            .iter()
            .map(|(referent, source)| {
                let source = if self.retained_projects.contains(referent) {
                    // Inner project output can redirect elsewhere, but discovery
                    // still uses the retained entry in this parent directory.
                    source.clone()
                } else if let Some(path) = completed.get(referent) {
                    direct_child_source(&self.snapshot.path, path)?
                } else {
                    // Unchanged or excluded children keep their existing allocation.
                    source.clone()
                };
                Ok((*referent, source))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        if order == self.children {
            return Ok(None);
        }

        super::meta_file::metadata_write_path(
            self.snapshot.vfs(),
            &self.snapshot.path.join("init.meta.json"),
        )?;
        let paths = [
            self.snapshot.path.join("init.meta.json"),
            self.snapshot.path.join("init.meta.jsonc"),
        ];
        let changes = staged.file_changes();
        let read_metadata = |bytes: &[u8], path: &Path| -> anyhow::Result<DirectoryMetadata> {
            let mut metadata: DirectoryMetadata =
                crate::json::from_slice_with_context(bytes, || {
                    format!(
                        "Could not read directory child order metadata at {}",
                        path.display()
                    )
                })?;
            metadata.path = path.to_owned();
            Ok(metadata)
        };
        let mut metadata = None;
        for path in &paths {
            if let Some((_, Some(bytes))) = changes.iter().find(|(candidate, _)| *candidate == path)
            {
                metadata = Some((path.clone(), read_metadata(bytes, path)?));
                break;
            }
        }
        if metadata.is_none() {
            for path in &paths {
                // A removed sidecar is not an existing owner of the final layout.
                if changes
                    .iter()
                    .any(|(candidate, bytes)| *candidate == path && bytes.is_none())
                {
                    continue;
                }
                if let Some(bytes) = self.snapshot.vfs().read(path).with_not_found()? {
                    metadata = Some((path.clone(), read_metadata(&bytes, path)?));
                    break;
                }
            }
        }
        let (path, mut metadata) = match metadata {
            Some(metadata) => metadata,
            None if file_child_order_is_default(&self.snapshot, &order) => return Ok(None),
            None => {
                let path = paths[0].clone();
                (path.clone(), read_metadata(b"{}", &path)?)
            }
        };
        metadata.child_order = order.into_iter().map(|(_, source)| source).collect();
        let bytes = crate::json::to_vec_pretty(&metadata)
            .context("Could not serialize finalized directory child order")?;
        Ok(Some((path, bytes)))
    }
}

/// Returns whether a directory should store its whole subtree in its
/// `init.meta.json` instead of writing a file for each descendant.
fn should_inline(snapshot: &SyncbackSnapshot) -> bool {
    // A partial Studio capture cannot grant authority to absorb omitted children.
    if snapshot.is_partial_studio_parent() {
        return false;
    }
    // Two-way sync rewrites one file at a time, so it keeps whichever layout
    // the directory already has on disk.
    if snapshot.is_scoped() {
        return has_inline_children(snapshot);
    }
    if !instances_as_directories(snapshot.project()) || snapshot.contains_script(snapshot.new) {
        return false;
    }
    // A model file needs a path of its own, which an inline descendant lacks.
    if snapshot.contains_model_tree(snapshot.new) {
        return false;
    }
    if let Some(old_inst) = snapshot.old_inst() {
        // Project-defined children are written by the project file.
        let has_project_children = old_inst.children().iter().any(|child| {
            snapshot.get_old_instance(*child).is_some_and(|child| {
                matches!(
                    child.metadata().instigating_source,
                    Some(InstigatingSource::ProjectNode { .. })
                )
            })
        });
        if has_project_children {
            return false;
        }
    }
    // Ignored subtrees are skipped per path, which an inline descendant lacks.
    let inst_path = snapshot.get_new_inst_path(snapshot.new);
    let prefix = format!("{inst_path}/");
    if snapshot.ignore_tree().is_some_and(|ignored| {
        ignored
            .iter()
            .any(|tree| inst_path.is_empty() || tree.starts_with(&prefix))
    }) {
        return false;
    }
    // A failure to read the rules keeps the per-path layout, which is checked.
    !inline_blocked_by_ignore_paths(snapshot).unwrap_or(true)
}

/// Returns whether `ignorePaths` excludes this directory's metadata or any path
/// its descendants are or would be written to. Inlining moves descendants into
/// the metadata, past the per-path checks syncback applies to each file, so an
/// excluded metadata file would drop the subtree and an excluded child would
/// leave its old file next to an inline copy.
fn inline_blocked_by_ignore_paths(snapshot: &SyncbackSnapshot) -> anyhow::Result<bool> {
    let Some(rules) = &snapshot.project().syncback_rules else {
        return Ok(false);
    };
    let globs = Some(rules.compile_globs()?);
    let base = snapshot.project().folder_location();
    let allowed = |path: &Path| is_valid_path(&globs, base, path);

    if !allowed(&snapshot.path.join("init.meta.json"))
        || !allowed(&snapshot.path.join("init.meta.jsonc"))
    {
        return Ok(true);
    }

    // Paths the descendants are written to today.
    if let Some(old) = snapshot.old {
        let mut pending = vec![old];
        while let Some(referent) = pending.pop() {
            let Some(instance) = snapshot.get_old_instance(referent) else {
                continue;
            };
            pending.extend(instance.children().iter().copied());
            if referent == old {
                continue;
            }
            if let Some(InstigatingSource::Path(path)) = &instance.metadata().instigating_source {
                if !allowed(path) {
                    return Ok(true);
                }
            }
        }
    }

    // Paths the descendants would be written to as their own files.
    let dom = snapshot.new_tree();
    let mut pending = vec![(snapshot.new, snapshot.path.clone())];
    while let Some((referent, directory)) = pending.pop() {
        let parent = dom.get_by_ref(referent).unwrap();
        // A directory with a model tree is never inlined, so none of these
        // descendants is written as a model file.
        let stems = unique_child_stems(dom, parent, None);
        for child_ref in parent.children() {
            let child = dom.get_by_ref(*child_ref).unwrap();
            let middleware = directory_middleware_for_instance(child);
            let stem = &stems[child_ref];
            let (path, meta) = if middleware.is_dir() {
                let path = directory.join(stem);
                let meta = path.join("init.meta.json");
                (path, meta)
            } else {
                let extension = extension_for_middleware(middleware);
                (
                    directory.join(format!("{stem}.{extension}")),
                    directory.join(format!("{stem}.meta.json")),
                )
            };
            if !allowed(&path) || !allowed(&meta) {
                return Ok(true);
            }
            if middleware.is_dir() {
                pending.push((*child_ref, path));
            }
        }
    }
    Ok(false)
}

/// Refuses to discard ordering outside the known, nonexcluded direct file sources.
/// Resolve selectors from tracked metadata, never by reading omitted child contents.
pub(crate) fn validate_partial_studio_child_order(
    snapshot: &SyncbackSnapshot,
) -> anyhow::Result<()> {
    let included_sources: HashSet<_> = snapshot
        .old_inst()
        .into_iter()
        .flat_map(|old| old.children())
        .filter(|child| !snapshot.studio_excludes_old(**child))
        .filter_map(|child| snapshot.get_old_instance(*child))
        .filter_map(|child| child_file_source(child.metadata(), &snapshot.path))
        .collect();
    for name in ["init.meta.json", "init.meta.jsonc"] {
        let path = snapshot.path.join(name);
        if let Some(contents) = snapshot.vfs().read(&path).with_not_found()? {
            let metadata = DirectoryMetadata::from_slice(&contents, path.clone())?;
            anyhow::ensure!(
                metadata
                    .child_order
                    .iter()
                    .all(|source| included_sources.contains(source)),
                "Cannot partially capture a parent whose childOrder references an excluded \
                 or unresolved source in {}",
                path.display()
            );
        }
    }
    Ok(())
}

/// Returns whether the existing directory stores any of its children inline.
pub(crate) fn has_inline_children(snapshot: &SyncbackSnapshot) -> bool {
    snapshot.old_inst().is_some_and(|old_inst| {
        old_inst.children().iter().any(|child| {
            snapshot
                .get_old_instance(*child)
                .is_some_and(|child| child.metadata().instigating_source.is_none())
        })
    })
}

/// Syncs back a directory whose descendants all live in its metadata. Any
/// file-backed children it used to have are removed.
fn syncback_dir_inline<'sync>(snapshot: &SyncbackSnapshot<'sync>) -> SyncbackReturn<'sync> {
    let mut removed_children = Vec::new();
    if !snapshot.is_scoped() {
        if let Some(old_inst) = snapshot.old_inst() {
            for child in old_inst.children() {
                let child = snapshot.get_old_instance(*child).unwrap();
                if matches!(
                    child.metadata().instigating_source,
                    Some(InstigatingSource::Path(_))
                ) {
                    removed_children.push(child);
                }
            }
        }
    }

    SyncbackReturn {
        fs_snapshot: FsSnapshot::new().with_added_dir(&snapshot.path),
        children: Vec::new(),
        removed_children,
    }
}

/// Serializes the children of `new` for its parent's metadata. Each is paired
/// with an existing instance so manually specified IDs survive rewrites.
fn inline_children(snapshot: &SyncbackSnapshot, new: Ref, old: Option<Ref>) -> Vec<InlineInstance> {
    let new_children = snapshot.get_new_instance(new).unwrap().children();
    let old_children: Vec<_> = old
        .and_then(|old| snapshot.get_old_instance(old))
        .map(|old| {
            old.children()
                .iter()
                .filter_map(|child| snapshot.get_old_instance(*child))
                .filter(|child| match child.metadata().instigating_source {
                    None => true,
                    // A scoped rewrite only covers instances already stored inline,
                    // so a file-backed sibling must not lend one of them its ID.
                    Some(InstigatingSource::Path(_)) => !snapshot.is_scoped(),
                    Some(InstigatingSource::ProjectNode { .. }) => false,
                })
                .collect()
        })
        .unwrap_or_default();
    let pairs = pair_children(snapshot, new_children, &old_children);

    new_children
        .iter()
        .zip(pairs)
        .map(|(child, old_child)| {
            let instance = snapshot.get_new_instance(*child).unwrap();
            let (properties, attributes) = serialize_values(
                &instance.class,
                filter_properties(snapshot.project(), instance),
            );
            // An instance's own `Rojo_Id` attribute is saved with its other
            // attributes and is what Ref properties point at, so an ID inherited
            // from the paired old instance only survives when the instance has
            // no attribute and no other instance claims that ID. Reordered
            // duplicate-named siblings can pair with each other's old instances,
            // and writing both IDs would make two instances share one.
            let id = old_child
                .and_then(|old| old.metadata().specified_id.as_ref())
                .map(ToString::to_string)
                .filter(|id| {
                    rojo_id_attribute(instance).is_none() && !snapshot.is_attribute_id(id)
                });

            InlineInstance {
                class_name: instance.class,
                name: Some(instance.name.clone()),
                id,
                properties,
                attributes,
                children: inline_children(snapshot, *child, old_child.map(|old| old.id())),
            }
        })
        .collect()
}

/// Pairs each new child with an old one, preferring the same position, then the
/// same name and class, then the same position and class to follow renames.
fn pair_children<'sync>(
    snapshot: &SyncbackSnapshot<'sync>,
    new_children: &[Ref],
    old_children: &[InstanceWithMeta<'sync>],
) -> Vec<Option<InstanceWithMeta<'sync>>> {
    let new: Vec<_> = new_children
        .iter()
        .map(|child| {
            let child = snapshot.get_new_instance(*child).unwrap();
            (child.name.as_str(), child.class)
        })
        .collect();
    let old: Vec<_> = old_children
        .iter()
        .map(|child| (child.name(), child.class_name()))
        .collect();
    pair_indices(&new, &old)
        .into_iter()
        .map(|pair| pair.map(|old_index| old_children[old_index]))
        .collect()
}

/// Pairs children by name and class, returning the old index for each new one.
/// Every pass is linear so rewriting a large inline folder stays cheap.
fn pair_indices(new: &[(&str, Ustr)], old: &[(&str, Ustr)]) -> Vec<Option<usize>> {
    let mut taken = vec![false; old.len()];
    let mut pairs: Vec<Option<usize>> = vec![None; new.len()];
    let shared = new.len().min(old.len());

    for index in 0..shared {
        if new[index] == old[index] {
            taken[index] = true;
            pairs[index] = Some(index);
        }
    }

    pair_remaining_by_name(new, old, &mut pairs, &mut taken);

    // A renamed child keeps its position and class.
    for index in 0..shared {
        if pairs[index].is_none() && !taken[index] && new[index].1 == old[index].1 {
            taken[index] = true;
            pairs[index] = Some(index);
        }
    }

    pairs
}

/// Queues keep duplicates in sibling order, without reusing a consumed entry.
fn pair_remaining_by_name(
    new: &[(&str, Ustr)],
    old: &[(&str, Ustr)],
    pairs: &mut [Option<usize>],
    taken: &mut [bool],
) {
    let mut queues: HashMap<(&str, Ustr), VecDeque<usize>> = HashMap::new();
    for (old_index, key) in old.iter().enumerate() {
        if !taken[old_index] {
            queues.entry(*key).or_default().push_back(old_index);
        }
    }
    for (index, pair) in pairs.iter_mut().enumerate() {
        if pair.is_some() {
            continue;
        }
        if let Some(old_index) = queues.get_mut(&new[index]).and_then(VecDeque::pop_front) {
            taken[old_index] = true;
            *pair = Some(old_index);
        }
    }
}

/// Pair logical siblings in their original order, independently of generated
/// stems. A released or sparse suffix must not steal another sibling's identity
/// just because it matches a newly allocated physical path.
fn pair_directory_indices(new: &[(&str, Ustr)], old: &[(&str, Ustr)]) -> Vec<Option<usize>> {
    let mut taken = vec![false; old.len()];
    let mut pairs = vec![None; new.len()];
    pair_remaining_by_name(new, old, &mut pairs, &mut taken);
    pairs
}

/// A class change or same-class rename can reuse only the unconsumed source at
/// its exact normalized output path. Logical name-and-class pairs have priority,
/// including retained legacy paths.
fn pair_directory_replacements(
    new: &[(&str, Ustr)],
    old: &[(&str, Ustr)],
    outputs: &[String],
    old_paths: &[String],
    pairs: &mut [Option<usize>],
) {
    let taken: HashSet<_> = pairs.iter().flatten().copied().collect();
    let claimed: HashSet<_> = outputs
        .iter()
        .zip(pairs.iter())
        .filter_map(|(path, pair)| pair.is_some().then_some(path))
        .collect();
    let mut available = HashMap::new();
    for (index, path) in old_paths.iter().enumerate() {
        // Ambiguous physical ownership must not transfer arbitrary metadata,
        // even if another owner has already paired and is moving elsewhere.
        available
            .entry(path)
            .and_modify(|entry| *entry = None)
            .or_insert_with(|| (!taken.contains(&index)).then_some(index));
    }
    for (index, pair) in pairs.iter_mut().enumerate() {
        if pair.is_some() || claimed.contains(&outputs[index]) {
            continue;
        }
        if let Some(Some(old_index)) = available.remove(&outputs[index]) {
            if new[index].0 == old[old_index].0 || new[index].1 == old[old_index].1 {
                *pair = Some(old_index);
            }
        }
    }
}

/// Canonical script suffix migrations retain their existing physical allocation
/// policy. Falling back by duplicate name here would send two sources to the same
/// canonical destination; unchanged (including released) paths use ordered pairing.
fn pair_script_migration_indices(
    new: &[(&str, Ustr)],
    old: &[(&str, Ustr)],
    new_paths: &[String],
    old_paths: &[String],
    migrating: &HashSet<(&str, Ustr)>,
    pairs: &mut [Option<usize>],
) {
    let mut old_groups: HashMap<_, Vec<usize>> = HashMap::new();
    let mut new_counts = HashMap::new();
    let mut paths = HashMap::new();
    for (index, key) in old.iter().enumerate() {
        old_groups.entry(*key).or_default().push(index);
        paths.insert((old_paths[index].as_str(), *key), index);
    }
    for key in new {
        *new_counts.entry(*key).or_insert(0) += 1;
    }
    for (index, key) in new.iter().enumerate() {
        if !migrating.contains(key) {
            continue;
        }
        pairs[index] = paths
            .remove(&(new_paths[index].as_str(), *key))
            .or_else(|| {
                let group = old_groups.get(key)?;
                (group.len() == 1 && new_counts[key] == 1).then_some(group[0])
            });
    }
}

/// A model relayout can displace a retained source, which must then use its own
/// allocated path. Other collisions still go through the existing write guards.
fn directory_fresh_outputs(
    fresh: &[String],
    kept: &[Option<String>],
    relayout: &[bool],
) -> Vec<bool> {
    let mut paths: HashMap<_, _> = kept
        .iter()
        .enumerate()
        .filter_map(|(index, path)| path.as_ref().map(|path| (path, index)))
        .collect();
    let mut needs_fresh: Vec<_> = kept.iter().map(Option::is_none).collect();
    let mut pending: Vec<_> = relayout
        .iter()
        .enumerate()
        .filter_map(|(index, relayout)| relayout.then_some(index))
        .collect();
    while let Some(index) = pending.pop() {
        if let Some(displaced) = paths.remove(&fresh[index]) {
            if !needs_fresh[displaced] {
                needs_fresh[displaced] = true;
                pending.push(displaced);
            }
        }
    }
    needs_fresh
}

/// Class replacements cannot retain a class-defining initializer, or keep a file
/// where the new class needs a directory. Unchanged classes retain the existing
/// canonical-script and model-relayout policies.
fn keeps_directory_layout(snapshot: &SyncbackSnapshot, new: Ref, old: InstanceWithMeta) -> bool {
    if !snapshot.keeps_model_layout(new, old) {
        return false;
    }
    if snapshot.get_new_instance(new).unwrap().class == old.class_name() {
        return true;
    }
    let Some(old_middleware) = old.metadata().middleware else {
        return true;
    };
    // A changed initializer must follow the incoming class, not inherit the
    // removed class's middleware in the default (non-directory) layout mode.
    let fresh = snapshot.with_new_path(snapshot.path.clone(), new, None);
    let middleware = crate::syncback::get_best_middleware(&fresh);
    let changes_initializer = matches!(
        old.class_name().as_str(),
        "Script" | "LocalScript" | "ModuleScript" | "LocalizationTable"
    ) || snapshot.get_new_instance(new).unwrap().class
        == "LocalizationTable";
    old_middleware.is_dir() == middleware.is_dir()
        && (!changes_initializer || old_middleware == middleware)
}

/// Full syncback must append after actual retained ordinals, not the count of
/// incoming siblings. The shared allocator also checks pending sidecar owners.
fn appended_directory_stem(
    child: &rbx_dom_weak::Instance,
    middleware: Middleware,
    maximum: u64,
    reserved: &HashSet<String>,
) -> anyhow::Result<String> {
    let required = maximum.checked_add(1).ok_or_else(|| {
        crate::syncback::OwnershipConflict(format!(
            "Sibling ordinals are exhausted for instance {:?}",
            child.name
        ))
    })?;
    free_child_stem(child, middleware, reserved, required)
        .map_err(|error| crate::syncback::OwnershipConflict(error.to_string()).into())
}

fn directory_output_names(child: &SyncbackSnapshot) -> Vec<String> {
    let mut names = vec![child
        .path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_lowercase()];
    if !crate::syncback::get_best_middleware(child).is_dir() {
        let stem = child.file_stem();
        names.push(format!("{stem}.meta.json").to_lowercase());
        names.push(format!("{stem}.meta.jsonc").to_lowercase());
    }
    names
}

fn reserve_directory_output(child: &SyncbackSnapshot, reserved: &mut HashSet<String>) {
    reserved.extend(directory_output_names(child));
}

/// Replacements must keep their logical ordinal exactly. Advancing past a taken
/// path could put this sibling after another retained sibling on the next reload.
fn replacement_directory_stem(
    child: &rbx_dom_weak::Instance,
    middleware: Middleware,
    number: u64,
    reserved: &HashSet<String>,
) -> anyhow::Result<String> {
    let stem = free_child_stem(child, middleware, reserved, number)
        .map_err(|error| crate::syncback::OwnershipConflict(error.to_string()))?;
    if sibling_number(&stem, &child.name, &child.class) != number {
        return Err(crate::syncback::OwnershipConflict(format!(
            "Cannot preserve sibling ordinal {number} for instance {:?} because another source owns its destination",
            child.name
        )).into());
    }
    Ok(stem)
}

pub fn syncback_dir_no_meta<'sync>(
    snapshot: &SyncbackSnapshot<'sync>,
) -> anyhow::Result<SyncbackReturn<'sync>> {
    let new_inst = snapshot.new_inst();

    let mut children = Vec::new();
    let mut removed_children = Vec::new();

    if instances_as_directories(snapshot.project()) {
        let mut stems = unique_child_stems(snapshot.new_tree(), new_inst, snapshot.model_trees());
        let mut old_children = Vec::new();
        let mut old_paths = Vec::new();
        let mut project_children = HashMap::new();
        if let Some(old_inst) = snapshot.old_inst() {
            for child in old_inst.children() {
                let inst = snapshot.get_old_instance(*child).unwrap();
                if matches!(
                    inst.metadata().instigating_source,
                    Some(InstigatingSource::ProjectNode { .. })
                ) {
                    // The project syncback handles one child per matching
                    // project node, so only skip that many new children.
                    *project_children.entry(inst.name()).or_insert(0) += 1;
                    continue;
                }
                let file_name = inst
                    .metadata()
                    .relevant_paths
                    .first()
                    .and_then(|path| path.file_name())
                    .and_then(|name| name.to_str());
                if let Some(file_name) = file_name {
                    old_paths.push(file_name.to_lowercase());
                    old_children.push(inst);
                }
            }
        }

        let mut fresh_children = Vec::new();
        let mut new_keys = Vec::new();
        for new_child_ref in new_inst.children() {
            let new_child = snapshot.get_new_instance(*new_child_ref).unwrap();
            if let Some(remaining) = project_children.get_mut(new_child.name.as_str()) {
                *remaining -= 1;
                if *remaining == 0 {
                    project_children.remove(new_child.name.as_str());
                }
                continue;
            }
            let stem = &stems[new_child_ref];
            let fresh = snapshot.with_stem(&snapshot.path, *new_child_ref, None, stem);
            new_keys.push((new_child.name.as_str(), new_child.class));
            fresh_children.push(fresh);
        }
        let old_keys: Vec<_> = old_children
            .iter()
            .map(|child| (child.name(), child.class_name()))
            .collect();
        let mut pairs = pair_directory_indices(&new_keys, &old_keys);
        let physical_name = |child: &SyncbackSnapshot<'_>| {
            child
                .path
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_lowercase()
        };
        let mut fresh_paths: Vec<_> = fresh_children.iter().map(physical_name).collect();
        let migrating: HashSet<_> = fresh_children
            .iter()
            .zip(&pairs)
            .enumerate()
            .filter_map(|(index, (fresh, pair))| {
                let old_index = (*pair)?;
                let old = old_children[old_index];
                if !keeps_directory_layout(snapshot, fresh.new, old) {
                    return None;
                }
                let paired = snapshot.with_stem(
                    &snapshot.path,
                    fresh.new,
                    Some(old.id()),
                    &stems[&fresh.new],
                );
                (physical_name(&paired) != old_paths[old_index]).then_some(new_keys[index])
            })
            .collect();
        if !migrating.is_empty() {
            pair_script_migration_indices(
                &new_keys,
                &old_keys,
                &fresh_paths,
                &old_paths,
                &migrating,
                &mut pairs,
            );
        }
        let paired_outputs: Vec<_> = fresh_children
            .iter()
            .zip(&pairs)
            .map(|(fresh, pair)| {
                pair.filter(|index| {
                    keeps_directory_layout(snapshot, fresh.new, old_children[*index])
                })
                .map(|index| {
                    physical_name(&snapshot.with_stem(
                        &snapshot.path,
                        fresh.new,
                        Some(old_children[index].id()),
                        &stems[&fresh.new],
                    ))
                })
                .unwrap_or_else(|| physical_name(fresh))
            })
            .collect();
        pair_directory_replacements(
            &new_keys,
            &old_keys,
            &paired_outputs,
            &old_paths,
            &mut pairs,
        );
        let relayout: Vec<_> = fresh_children
            .iter()
            .zip(&pairs)
            .map(|(fresh, pair)| {
                pair.is_some_and(|index| {
                    !keeps_directory_layout(snapshot, fresh.new, old_children[index])
                })
            })
            .collect();
        // Assign potential replacements before deciding which retained sources a
        // relayout displaces. Vector positions backfill sparse exports and can
        // reverse mixed-layout siblings, including legacy and natural names.
        let mut seen_names = HashSet::new();
        let duplicate_names: HashSet<_> = new_keys
            .iter()
            .map(|key| key.0.to_lowercase())
            .filter(|name| !seen_names.insert(name.clone()))
            .collect();
        let mut preserved_numbers = vec![None; fresh_children.len()];
        for (index, fresh) in fresh_children.iter_mut().enumerate() {
            let Some(old_index) = pairs[index] else {
                continue;
            };
            let old = old_children[old_index];
            if migrating.contains(&new_keys[index])
                || old.name().to_lowercase() != new_keys[index].0.to_lowercase()
            {
                continue;
            }
            let number = sibling_number(&old_paths[old_index], old.name(), &old.class_name());
            // A retained singleton may already have a higher allocation to make
            // way for an unrelated model (FX versus FX.rbxm). That displacement
            // cannot reorder logical peers, but must never backfill a sparse floor.
            let allocated =
                sibling_number(&fresh_paths[index], new_keys[index].0, &new_keys[index].1);
            if !relayout[index]
                && !duplicate_names.contains(&new_keys[index].0.to_lowercase())
                && allocated > number
            {
                preserved_numbers[index] = Some(allocated);
                continue;
            }
            let stem = replacement_directory_stem(
                fresh.new_inst(),
                crate::syncback::get_best_middleware(fresh),
                number,
                &HashSet::new(),
            )?;
            *fresh = snapshot.with_stem(&snapshot.path, fresh.new, None, &stem);
            fresh_paths[index] = physical_name(fresh);
            stems.insert(fresh.new, stem);
            preserved_numbers[index] = Some(number);
        }
        let kept_paths: Vec<_> = fresh_children
            .iter()
            .zip(&pairs)
            .map(|(fresh, pair)| {
                let old = old_children[(*pair)?];
                keeps_directory_layout(snapshot, fresh.new, old).then(|| {
                    physical_name(&snapshot.with_stem(
                        &snapshot.path,
                        fresh.new,
                        Some(old.id()),
                        &stems[&fresh.new],
                    ))
                })
            })
            .collect();
        let needs_fresh = directory_fresh_outputs(&fresh_paths, &kept_paths, &relayout);
        let consumed: HashSet<_> = pairs.iter().flatten().copied().collect();
        let retained_names: HashSet<_> = pairs
            .iter()
            .enumerate()
            .filter_map(|(index, pair)| pair.map(|_| new_keys[index].0.to_lowercase()))
            .collect();
        let unconsumed_names: HashSet<_> = old_keys
            .iter()
            .enumerate()
            .filter(|(index, _)| !consumed.contains(index))
            .map(|(_, key)| key.0.to_lowercase())
            .collect();
        // A dropped migration pair or an unconsumed same-named owner still goes
        // through the existing conflict guards. Only genuine additions append.
        let additions: Vec<_> = new_keys
            .iter()
            .enumerate()
            .map(|(index, key)| {
                pairs[index].is_none()
                    && !migrating.contains(key)
                    && retained_names.contains(&key.0.to_lowercase())
                    && !unconsumed_names.contains(&key.0.to_lowercase())
            })
            .collect();
        if additions.iter().any(|addition| *addition) {
            let mut maximums: HashMap<String, u64> = HashMap::new();
            let mut reserved = HashSet::new();
            if snapshot
                .vfs()
                .metadata(&snapshot.path)
                .with_not_found()?
                .is_some_and(|metadata| metadata.is_dir())
            {
                for entry in snapshot.vfs().read_dir(&snapshot.path)? {
                    let entry = entry?;
                    if let Some(name) = entry.path().file_name() {
                        reserved.insert(name.to_string_lossy().to_lowercase());
                    }
                }
            }
            for (index, fresh) in fresh_children.iter().enumerate() {
                if additions[index] {
                    continue;
                }
                let output = if needs_fresh[index] {
                    snapshot.with_new_path(fresh.path.clone(), fresh.new, None)
                } else {
                    snapshot.with_stem(
                        &snapshot.path,
                        fresh.new,
                        pairs[index].map(|old| old_children[old].id()),
                        &stems[&fresh.new],
                    )
                };
                reserve_directory_output(&output, &mut reserved);
                let ordinal = sibling_number(
                    &physical_name(&output),
                    new_keys[index].0,
                    &new_keys[index].1,
                );
                maximums
                    .entry(new_keys[index].0.to_lowercase())
                    .and_modify(|maximum| *maximum = (*maximum).max(ordinal))
                    .or_insert(ordinal);
            }
            for (index, fresh) in fresh_children.iter_mut().enumerate() {
                if !additions[index] {
                    continue;
                }
                let child = fresh.new_inst();
                let key = child.name.to_lowercase();
                let middleware = crate::syncback::get_best_middleware(fresh);
                let stem = appended_directory_stem(child, middleware, maximums[&key], &reserved)?;
                *fresh = snapshot.with_stem(&snapshot.path, fresh.new, None, &stem);
                fresh_paths[index] = physical_name(fresh);
                maximums.insert(
                    key,
                    sibling_number(&fresh_paths[index], &child.name, &child.class),
                );
                reserve_directory_output(fresh, &mut reserved);
                stems.insert(fresh.new, stem);
            }
        }
        let mut outputs = HashSet::new();
        let unpaired_paths: HashSet<_> = old_paths
            .iter()
            .enumerate()
            .filter_map(|(index, path)| (!consumed.contains(&index)).then_some(path))
            .collect();
        for (index, fresh) in fresh_paths.iter().enumerate() {
            let output = if needs_fresh[index] {
                fresh
            } else {
                kept_paths[index].as_ref().unwrap()
            };
            if !outputs.insert(output) || unpaired_paths.contains(output) {
                return Err(crate::syncback::OwnershipConflict(format!(
                    "Cannot stage directory children at the same destination {} because another source owns its destination",
                    snapshot.path.join(output).display()
                )).into());
            }
        }
        if preserved_numbers
            .iter()
            .zip(&needs_fresh)
            .any(|(number, fresh)| number.is_some() && *fresh)
        {
            // Only paired, freshly rebuilt owners release their source paths.
            // Unpaired removals, unknown files, and project-owned entries cannot
            // justify reusing a destination, even if they would later disappear.
            let removed: HashSet<_> = pairs
                .iter()
                .zip(&needs_fresh)
                .filter_map(|(pair, fresh)| pair.filter(|_| *fresh))
                .collect();
            // Ownership uses actual physical paths, not collision keys. On a
            // case-sensitive filesystem, TWIN.meta.json cannot release an
            // unrelated Twin.meta.json entry. Canonicalize tracked paths to use
            // their on-disk spelling even when the filesystem ignores case.
            let mut source_owners: HashMap<_, Vec<usize>> = HashMap::new();
            for (index, old) in old_children.iter().enumerate() {
                if let Some(source) = snapshot
                    .vfs()
                    .canonicalize(&old.metadata().relevant_paths[0])
                    .with_not_found()?
                {
                    source_owners.entry(source).or_default().push(index);
                }
                if old
                    .metadata()
                    .middleware
                    .is_some_and(|middleware| !middleware.is_dir())
                {
                    let source = &old.metadata().relevant_paths[0];
                    for path in old.metadata().relevant_paths.iter().skip(1) {
                        if path.parent() == source.parent()
                            && path.file_name().is_some_and(|name| {
                                let name = name.to_string_lossy();
                                name.ends_with(".meta.json") || name.ends_with(".meta.jsonc")
                            })
                        {
                            if let Some(path) =
                                snapshot.vfs().canonicalize(path).with_not_found()?
                            {
                                source_owners.entry(path).or_default().push(index);
                            }
                        }
                    }
                }
            }
            let mut disk_reserved = HashSet::new();
            if snapshot
                .vfs()
                .metadata(&snapshot.path)
                .with_not_found()?
                .is_some_and(|meta| meta.is_dir())
            {
                let directory = snapshot.vfs().canonicalize(&snapshot.path)?;
                for entry in snapshot.vfs().read_dir(&snapshot.path)? {
                    let entry = entry?;
                    let name = entry.path().file_name().unwrap();
                    // Keep this entry's exact name rather than resolving it as
                    // a symlink, which could lend another entry's ownership.
                    let physical = directory.join(name);
                    if !source_owners
                        .get(&physical)
                        .is_some_and(|owners| owners.iter().all(|owner| removed.contains(owner)))
                    {
                        disk_reserved.insert(name.to_string_lossy().to_lowercase());
                    }
                }
            }
            let pending: Vec<_> = fresh_children
                .iter()
                .enumerate()
                .map(|(index, fresh)| {
                    if needs_fresh[index] {
                        directory_output_names(fresh)
                    } else {
                        directory_output_names(&snapshot.with_stem(
                            &snapshot.path,
                            fresh.new,
                            pairs[index].map(|old| old_children[old].id()),
                            &stems[&fresh.new],
                        ))
                    }
                })
                .collect();
            let mut counts = HashMap::new();
            for path in pending.iter().flatten() {
                *counts.entry(path.clone()).or_insert(0usize) += 1;
            }
            let mut reserved = disk_reserved.clone();
            reserved.extend(counts.keys().cloned());
            for (index, fresh) in fresh_children.iter().enumerate() {
                let Some(number) = preserved_numbers[index].filter(|_| needs_fresh[index]) else {
                    continue;
                };
                // Remove only this output's own reservation. Counts keep a
                // colliding peer's file or either sidecar reserved in linear time.
                for path in &pending[index] {
                    if counts[path] == 1 && !disk_reserved.contains(path) {
                        reserved.remove(path);
                    }
                }
                replacement_directory_stem(
                    fresh.new_inst(),
                    crate::syncback::get_best_middleware(fresh),
                    number,
                    &reserved,
                )?;
                reserved.extend(pending[index].iter().cloned());
            }
        }
        let mut old_children: Vec<_> = old_children.into_iter().map(Some).collect();
        let mut layout_changed = false;
        for ((fresh, pair), needs_fresh) in fresh_children.into_iter().zip(pairs).zip(needs_fresh) {
            let old_child = pair.and_then(|index| old_children[index].take());
            if let Some(old_child) = old_child.filter(|_| needs_fresh) {
                snapshot.validate_layout_change(old_child)?;
                removed_children.push(old_child);
                layout_changed = true;
                children.push(snapshot.with_fresh_path(fresh.path, fresh.new, old_child.id()));
                continue;
            }
            children.push(match old_child {
                Some(old_child) => snapshot.with_stem(
                    &snapshot.path,
                    fresh.new,
                    Some(old_child.id()),
                    &stems[&fresh.new],
                ),
                None => fresh,
            });
        }
        // Relayout outputs can also replace unpaired old sources. Check those
        // removals for ignored files just like the explicitly displaced sources.
        if layout_changed {
            for old_child in old_children.iter().flatten() {
                snapshot.validate_layout_change(*old_child)?;
            }
        }
        removed_children.extend(old_children.into_iter().flatten());
    } else {
        children_by_name(snapshot, &mut children, &mut removed_children)?;
    }
    retain_materialized_inline_metadata(snapshot, &mut children);

    let mut fs_snapshot = FsSnapshot::new();

    if let Some(old_ref) = snapshot.old {
        let new_hash = hash_json_instance(snapshot.project(), snapshot.new_tree(), snapshot.new)
            .expect("new Instance should be hashable");
        let old_hash = hash_json_instance(snapshot.project(), snapshot.old_tree(), old_ref)
            .expect("old Instance should be hashable");

        if old_hash != new_hash {
            fs_snapshot.add_dir(&snapshot.path);
        } else {
            log::debug!(
                "Skipping reserializing directory {} because old and new tree hash the same",
                new_inst.name
            );
        }
    } else {
        fs_snapshot.add_dir(&snapshot.path);
    }

    Ok(SyncbackReturn {
        fs_snapshot,
        children,
        removed_children,
    })
}

/// Inline provenance carries authored IDs, but never lends an old path or middleware
/// to a freshly allocated file. Removed physical owners remain root-metadata-only.
fn materialized_inline_source(snapshot: &SyncbackSnapshot) -> Option<Ref> {
    snapshot.metadata_source.filter(|old| {
        snapshot
            .get_old_instance(*old)
            .is_some_and(|instance| instance.metadata().instigating_source.is_none())
    })
}

fn retain_materialized_inline_metadata(
    snapshot: &SyncbackSnapshot,
    children: &mut [SyncbackSnapshot],
) {
    let old_inline: Vec<_> = snapshot
        .old
        .or_else(|| materialized_inline_source(snapshot))
        .and_then(|old| snapshot.get_old_instance(old))
        .into_iter()
        .flat_map(|old| old.children().to_vec())
        .filter_map(|old| snapshot.get_old_instance(old))
        .filter(|old| old.metadata().instigating_source.is_none())
        .collect();
    let fresh: Vec<_> = children
        .iter()
        .enumerate()
        .filter(|(_, child)| child.old.is_none() && child.metadata_source.is_none())
        .map(|(index, child)| (index, child.new))
        .collect();
    let new: Vec<_> = fresh.iter().map(|(_, referent)| *referent).collect();
    for ((index, _), old) in fresh
        .into_iter()
        .zip(pair_children(snapshot, &new, &old_inline))
    {
        if let Some(old) = old {
            children[index].metadata_source = Some(old.id());
        }
    }
}

/// Validate the actual model carrier, including one selected after directory failure.
/// An existing directory lends its whole owned subtree. Fresh provenance remains
/// source-less only; a removed physical owner must not lend unrelated descendants.
pub(super) fn validate_inline_model_identity(snapshot: &SyncbackSnapshot) -> anyhow::Result<()> {
    let physical_owner = snapshot.old.filter(|old| {
        snapshot.get_old_instance(*old).is_some_and(|instance| {
            instance
                .metadata()
                .middleware
                .is_some_and(|middleware| middleware.is_dir())
        })
    });
    if physical_owner
        .or_else(|| materialized_inline_source(snapshot))
        .is_some_and(|old| {
            has_unrepresented_inline_descendant_id(
                snapshot,
                snapshot.new,
                old,
                physical_owner.is_some(),
            )
        })
    {
        return Err(crate::syncback::OwnershipConflict(format!(
            "Cannot materialize {} as a model without discarding nested inline identity",
            snapshot.path.display()
        ))
        .into());
    }
    Ok(())
}

fn has_unrepresented_inline_descendant_id(
    snapshot: &SyncbackSnapshot,
    new: Ref,
    old: Ref,
    include_physical: bool,
) -> bool {
    let mut pending = vec![(new, old)];
    while let Some((new, old)) = pending.pop() {
        let new_children = snapshot.get_new_instance(new).unwrap().children();
        let old_children: Vec<_> = snapshot
            .get_old_instance(old)
            .unwrap()
            .children()
            .iter()
            .filter_map(|old| snapshot.get_old_instance(*old))
            .filter(|old| include_physical || old.metadata().instigating_source.is_none())
            .collect();
        for (new, old) in
            new_children
                .iter()
                .zip(pair_children(snapshot, new_children, &old_children))
        {
            if let Some(old) = old {
                if old.metadata().specified_id.is_some()
                    && rojo_id_attribute(snapshot.get_new_instance(*new).unwrap()).is_none()
                {
                    return true;
                }
                pending.push((*new, old.id()));
            }
        }
    }
    false
}

/// Pairs the children of a directory with the old tree by Instance name, which
/// requires every child to have a unique name.
fn children_by_name<'sync>(
    snapshot: &SyncbackSnapshot<'sync>,
    children: &mut Vec<SyncbackSnapshot<'sync>>,
    removed_children: &mut Vec<InstanceWithMeta<'sync>>,
) -> anyhow::Result<()> {
    let new_inst = snapshot.new_inst();

    // We have to enforce unique child names for the file system.
    let mut child_names = HashSet::with_capacity(new_inst.children().len());
    let mut duplicate_set = HashSet::new();
    for child_ref in new_inst.children() {
        let child = snapshot.get_new_instance(*child_ref).unwrap();
        if !child_names.insert(child.name.to_lowercase()) {
            duplicate_set.insert(child.name.as_str());
        }
    }
    if !duplicate_set.is_empty() {
        if duplicate_set.len() <= 25 {
            anyhow::bail!(
                "Instance has children with duplicate name (case may not exactly match):\n {}",
                duplicate_set.into_iter().collect::<Vec<&str>>().join(", ")
            );
        }
        anyhow::bail!("Instance has more than 25 children with duplicate names");
    }

    if let Some(old_inst) = snapshot.old_inst() {
        let mut old_child_map = HashMap::with_capacity(old_inst.children().len());
        for child in old_inst.children() {
            let inst = snapshot.get_old_instance(*child).unwrap();
            old_child_map.insert(inst.name(), inst);
        }

        for new_child_ref in new_inst.children() {
            let new_child = snapshot.get_new_instance(*new_child_ref).unwrap();
            if let Some(old_child) = old_child_map.remove(new_child.name.as_str()) {
                if old_child.metadata().relevant_paths.is_empty() {
                    // Inline children have no separate source to retain. A full
                    // directory export must materialize them before clearing metadata,
                    // but source-less project nodes still belong to the project writer.
                    if old_child.metadata().instigating_source.is_none() {
                        children.push(snapshot.with_joined_path(*new_child_ref, None)?);
                    }
                    continue;
                } else if matches!(
                    old_child.metadata().instigating_source,
                    Some(InstigatingSource::ProjectNode { .. })
                ) {
                    log::debug!(
                        "Skipping instance {} because it originates in a project file",
                        old_child.name()
                    );
                    continue;
                } else if !keeps_directory_layout(snapshot, *new_child_ref, old_child) {
                    snapshot.validate_layout_change(old_child)?;
                    let fresh = snapshot.with_joined_path(*new_child_ref, None)?;
                    children.push(snapshot.with_fresh_path(fresh.path, fresh.new, old_child.id()));
                    removed_children.push(old_child);
                    continue;
                }
                // This child exists in both doms. Pass it on.
                children.push(snapshot.with_joined_path(*new_child_ref, Some(old_child.id()))?);
            } else {
                // The child only exists in the the new dom
                children.push(snapshot.with_joined_path(*new_child_ref, None)?);
            }
        }
        // Any children that are in the old dom but not the new one are removed.
        removed_children.extend(old_child_map.into_values());
    } else {
        // There is no old instance. Just add every child.
        for new_child_ref in new_inst.children() {
            children.push(snapshot.with_joined_path(*new_child_ref, None)?);
        }
    }

    Ok(())
}

#[cfg(test)]
mod test {
    use super::*;

    use memofs::{InMemoryFs, VfsSnapshot};
    use rbx_dom_weak::{types::Variant, ustr};

    use crate::syncback::sanitize_stem;

    fn directory_syncback_fixture(
        source: VfsSnapshot,
        rules: &str,
    ) -> (Vfs, crate::Project, memofs::test_support::RecordingHandle) {
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot(
            "/project",
            VfsSnapshot::dir([
                (
                    "default.project.json",
                    VfsSnapshot::file(format!(
                        r#"{{"name":"Test","tree":{{"$path":"Source"}},"syncbackRules":{rules}}}"#
                    )),
                ),
                ("Source", source),
            ]),
        )
        .unwrap();
        let (backend, recording) = memofs::test_support::RecordingBackend::new(imfs);
        let vfs = Vfs::new(backend);
        vfs.set_watch_enabled(false);
        let project = crate::Project::load_exact(
            &vfs,
            Path::new("/project/default.project.json"),
            Some("Test"),
        )
        .unwrap();
        (vfs, project, recording)
    }

    fn directory_syncback_tree(vfs: &Vfs, project: &crate::Project) -> crate::snapshot::RojoTree {
        crate::snapshot::RojoTree::new(
            snapshot_from_vfs(&InstanceContext::default(), vfs, &project.file_location)
                .unwrap()
                .unwrap(),
        )
    }

    #[test]
    fn dual_directory_metadata_refuses_before_duplicate_name_fallback() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        let (vfs, project, recording) = directory_syncback_fixture(
            VfsSnapshot::dir([(
                "Holder",
                VfsSnapshot::dir([
                    ("init.meta.json", VfsSnapshot::file("{}")),
                    ("init.meta.jsonc", VfsSnapshot::file("// Second owner.\n{}")),
                ]),
            )]),
            "{}",
        );
        let mut tree = directory_syncback_tree(&vfs, &project);
        let before = vfs.snapshot_tree(Path::new("/project")).unwrap();
        let incoming = WeakDom::new(
            InstanceBuilder::new("Folder")
                .with_name("Test")
                .with_child(
                    InstanceBuilder::new("Folder")
                        .with_name("Holder")
                        .with_child(InstanceBuilder::new("Folder").with_name("Twin"))
                        .with_child(InstanceBuilder::new("Folder").with_name("Twin")),
                )
                .with_child(InstanceBuilder::new("Folder").with_name("Added")),
        );
        recording.start();
        let error = crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project)
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("hold this instance's metadata"),
            "{error:#}"
        );
        assert!(recording.stop().keys().all(|call| matches!(
            call.operation,
            "read" | "read_dir" | "metadata" | "exists" | "canonicalize"
        )));
        assert_eq!(vfs.snapshot_tree(Path::new("/project")).unwrap(), before);
    }

    #[test]
    fn child_order_fallback_rechecks_default_physical_order_without_initial_metadata() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        // Zed sorts before Zed!, but Zed.rbxm sorts after Zed!.luau.
        let (vfs, project, _) = directory_syncback_fixture(VfsSnapshot::empty_dir(), "{}");
        let mut tree = directory_syncback_tree(&vfs, &project);
        let incoming = || {
            WeakDom::new(
                InstanceBuilder::new("Folder")
                    .with_name("Test")
                    .with_child(
                        InstanceBuilder::new("Folder")
                            .with_name("Zed")
                            .with_child(InstanceBuilder::new("Folder").with_name("Twin"))
                            .with_child(InstanceBuilder::new("Folder").with_name("Twin")),
                    )
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name("Zed!")
                            .with_property("Source", "return 7"),
                    ),
            )
        };
        let output = crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project).unwrap();
        output.write_to_vfs("/project", &vfs).unwrap();
        let path = Path::new("/project/Source/init.meta.json");
        let metadata: serde_json::Value =
            crate::json::from_slice(&vfs.read(path).unwrap()).unwrap();
        assert_eq!(
            metadata,
            serde_json::json!({"childOrder":[{"file":"Zed.rbxm"},{"file":"Zed!.luau"}]})
        );
        let mut tree = directory_syncback_tree(&vfs, &project);
        assert_eq!(
            tree.root()
                .children()
                .iter()
                .map(|id| tree.get_instance(*id).unwrap().name())
                .collect::<Vec<_>>(),
            ["Zed", "Zed!"]
        );
        let output = crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project).unwrap();
        assert!(output.added_files().is_empty());
        assert!(output.removed_paths().is_empty());
    }

    #[test]
    fn child_order_fallback_preserves_staged_metadata_and_existing_jsonc_path() {
        use rbx_dom_weak::{types::Attributes, InstanceBuilder, WeakDom};

        for extension in ["json", "jsonc"] {
            let filename = format!("init.meta.{extension}");
            let (vfs, project, _) = directory_syncback_fixture(
                VfsSnapshot::dir([(
                    "Holder".to_owned(),
                    VfsSnapshot::dir([
                        (
                            filename.clone(),
                            VfsSnapshot::file(
                                r#"{"$schema":"schema.json","id":"holder-id","properties":{"Archivable":false},"attributes":{"Marker":"old"}}"#,
                            ),
                        ),
                        ("Alpha.luau".into(), VfsSnapshot::file("return 7")),
                        ("Zed".into(), VfsSnapshot::empty_dir()),
                    ]),
                )]),
                "{}",
            );
            let mut attributes = Attributes::new();
            attributes.insert("Marker".into(), Variant::String("updated".into()));
            let incoming = || {
                WeakDom::new(
                    InstanceBuilder::new("Folder").with_name("Test").with_child(
                        InstanceBuilder::new("Folder")
                            .with_name("Holder")
                            .with_property("Archivable", false)
                            .with_property("Attributes", attributes.clone())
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
                    ),
                )
            };
            let mut tree = directory_syncback_tree(&vfs, &project);
            let output =
                crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project).unwrap();
            output.write_to_vfs("/project", &vfs).unwrap();
            let path = Path::new("/project/Source/Holder").join(&filename);
            let bytes = vfs.read(&path).unwrap();
            let metadata: serde_json::Value = crate::json::from_slice(&bytes).unwrap();
            assert_eq!(metadata["$schema"], "schema.json");
            assert_eq!(metadata["id"], "holder-id");
            assert_eq!(metadata["properties"]["Archivable"], false);
            assert_eq!(metadata["attributes"]["Marker"], "updated");
            assert_eq!(
                metadata["childOrder"],
                serde_json::json!([{"file":"Zed.rbxm"},{"file":"Alpha.luau"}])
            );
            assert_eq!(
                vfs.read("/project/Source/Holder/Alpha.luau")
                    .unwrap()
                    .as_slice(),
                b"return 7"
            );
            if extension == "jsonc" {
                assert!(!vfs.exists("/project/Source/Holder/init.meta.json").unwrap());
            }
            let mut tree = directory_syncback_tree(&vfs, &project);
            let output =
                crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project).unwrap();
            assert!(output.added_files().is_empty());
            assert!(output.removed_paths().is_empty());
            assert_eq!(vfs.read(&path).unwrap(), bytes);
        }
    }

    #[test]
    fn child_order_fallback_refuses_excluded_required_metadata_without_writes() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for other in ["Alpha", "Zed!"] {
            let (vfs, project, recording) = directory_syncback_fixture(
                VfsSnapshot::empty_dir(),
                r#"{"ignorePaths":["Source/init.meta.json"]}"#,
            );
            let before = vfs.snapshot_tree(Path::new("/project")).unwrap();
            let mut tree = directory_syncback_tree(&vfs, &project);
            let incoming = WeakDom::new(
                InstanceBuilder::new("Folder")
                    .with_name("Test")
                    .with_child(
                        InstanceBuilder::new("Folder")
                            .with_name("Zed")
                            .with_child(InstanceBuilder::new("Folder").with_name("Twin"))
                            .with_child(InstanceBuilder::new("Folder").with_name("Twin")),
                    )
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name(other)
                            .with_property("Source", "return 7"),
                    ),
            );
            recording.start();
            let error = crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project)
                .err()
                .unwrap();
            assert!(
                error
                    .downcast_ref::<crate::syncback::IgnoreConflict>()
                    .is_some(),
                "{error:#}"
            );
            assert!(error
                .to_string()
                .contains("required directory child order metadata"));
            assert_eq!(vfs.snapshot_tree(Path::new("/project")).unwrap(), before);
            assert!(recording.stop().keys().all(|call| matches!(
                call.operation,
                "read" | "read_dir" | "metadata" | "exists" | "canonicalize" | "snapshot_tree"
            )));
        }
    }

    #[test]
    fn child_order_export_uses_allocated_sources_for_directories_and_initializers() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for root_script in [false, true] {
            let (vfs, project, _) = directory_syncback_fixture(
                VfsSnapshot::empty_dir(),
                r#"{"instancesAsDirectories":true}"#,
            );
            let mut tree = directory_syncback_tree(&vfs, &project);
            let mut root = InstanceBuilder::new(if root_script { "ModuleScript" } else { "Model" })
                .with_name("Packet")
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
                )
                .with_child(
                    InstanceBuilder::new("StringValue")
                        .with_name("Message")
                        .with_property("Value", "native text"),
                )
                .with_child(
                    InstanceBuilder::new("Folder")
                        .with_name("InlineGroup")
                        .with_child(InstanceBuilder::new("Part").with_name("Z"))
                        .with_child(InstanceBuilder::new("Part").with_name("A")),
                );
            if root_script {
                root = root.with_property("Source", "return 5");
            }
            let incoming = WeakDom::new(
                InstanceBuilder::new("Folder")
                    .with_name("Test")
                    .with_child(root),
            );
            let output =
                crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project).unwrap();
            output.write_to_vfs("/project", &vfs).unwrap();
            let root_path = Path::new("/project/Source/Packet");
            let metadata: serde_json::Value =
                crate::json::from_slice(&vfs.read(root_path.join("init.meta.json")).unwrap())
                    .unwrap();
            assert_eq!(
                metadata["childOrder"],
                serde_json::json!([
                    {"file": "Zed.luau"}, {"file": "Alpha"}, {"file": "Twin.luau"},
                    {"file": "Twin.__2"},
                    {"file": format!("{}.luau", sanitize_stem("bad/name", "ModuleScript"))},
                    {"file": "Message.txt"}, {"file": "InlineGroup"}
                ])
            );
            assert!(metadata.get("children").is_none());
            assert!(metadata["properties"].get("Source").is_none());
            let inline: serde_json::Value = crate::json::from_slice(
                &vfs.read(root_path.join("InlineGroup/init.meta.json"))
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(
                inline["childOrder"],
                serde_json::json!([{"inline": 0}, {"inline": 1}])
            );
            assert_eq!(inline["children"][0]["name"], "Z");
            assert_eq!(inline["children"][1]["name"], "A");
            let rebuilt = snapshot_from_vfs(&InstanceContext::default(), &vfs, root_path)
                .unwrap()
                .unwrap();
            let names: Vec<&str> = rebuilt
                .children
                .iter()
                .map(|child| child.name.as_ref())
                .collect();
            assert_eq!(
                names,
                [
                    "Zed",
                    "Alpha",
                    "Twin",
                    "Twin",
                    "bad/name",
                    "Message",
                    "InlineGroup"
                ]
            );
            assert!(rebuilt.children[2].children.is_empty());
            assert_eq!(rebuilt.children[3].children[0].name, "Child");
            if root_script {
                assert_eq!(
                    rebuilt.properties[&ustr("Source")],
                    Variant::String("return 5".into())
                );
            }
        }
    }

    #[test]
    fn child_order_export_preserves_project_mounted_root_without_owning_its_values() {
        use rbx_dom_weak::{types::Attributes, InstanceBuilder, WeakDom};

        let (vfs, project, _) = directory_syncback_fixture(
            VfsSnapshot::empty_dir(),
            r#"{"instancesAsDirectories":true}"#,
        );
        let mut tree = directory_syncback_tree(&vfs, &project);
        let mut attributes = Attributes::new();
        attributes.insert("Captured".into(), Variant::String("root value".into()));
        let incoming = || {
            WeakDom::new(
                InstanceBuilder::new("Folder")
                    .with_name("Test")
                    .with_property("Attributes", attributes.clone())
                    .with_child(InstanceBuilder::new("Folder").with_name("Zed"))
                    .with_child(InstanceBuilder::new("Folder").with_name("Alpha")),
            )
        };
        let output = crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project).unwrap();
        output.write_to_vfs("/project", &vfs).unwrap();
        let path = Path::new("/project/Source/init.meta.json");
        let bytes = vfs.read(path).unwrap();
        let metadata: serde_json::Value = crate::json::from_slice(&bytes).unwrap();
        assert_eq!(
            metadata,
            serde_json::json!({"childOrder": [{"file": "Zed"}, {"file": "Alpha"}]})
        );
        let project_bytes = vfs.read("/project/default.project.json").unwrap();
        let saved_project: serde_json::Value = crate::json::from_slice(&project_bytes).unwrap();
        assert_eq!(
            saved_project["tree"]["$attributes"]["Captured"],
            "root value"
        );
        let rebuilt = snapshot_from_vfs(
            &InstanceContext::default(),
            &vfs,
            Path::new("/project/default.project.json"),
        )
        .unwrap()
        .unwrap();
        let names: Vec<&str> = rebuilt
            .children
            .iter()
            .map(|child| child.name.as_ref())
            .collect();
        assert_eq!(names, ["Zed", "Alpha"]);
        let project = crate::Project::load_exact(
            &vfs,
            Path::new("/project/default.project.json"),
            Some("Test"),
        )
        .unwrap();
        let mut tree = directory_syncback_tree(&vfs, &project);
        let output = crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project).unwrap();
        output.write_to_vfs("/project", &vfs).unwrap();
        assert_eq!(vfs.read(path).unwrap(), bytes);
        assert_eq!(
            vfs.read("/project/default.project.json").unwrap(),
            project_bytes
        );
    }

    #[test]
    fn child_order_project_root_relayout_does_not_duplicate_existing_inline_children() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for (extension, directories) in ["json", "jsonc"]
            .into_iter()
            .flat_map(|extension| [false, true].map(move |directories| (extension, directories)))
        {
            let filename = format!("init.meta.{extension}");
            let (vfs, project, _) = directory_syncback_fixture(
                VfsSnapshot::dir([
                    ("Alpha.luau".to_owned(), VfsSnapshot::file("return 1")),
                    ("Zed.luau".to_owned(), VfsSnapshot::file("return 2")),
                    (
                        filename.clone(),
                        VfsSnapshot::file(
                            r#"{"$schema":"schema.json","children":[{"className":"Folder","name":"Data"}]}"#,
                        ),
                    ),
                ]),
                &format!(r#"{{"instancesAsDirectories":{directories}}}"#),
            );
            let mut tree = directory_syncback_tree(&vfs, &project);
            let incoming = WeakDom::new(
                InstanceBuilder::new("Folder")
                    .with_name("Test")
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name("Zed")
                            .with_property("Source", "return 2"),
                    )
                    .with_child(InstanceBuilder::new("Folder").with_name("Data"))
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name("Alpha")
                            .with_property("Source", "return 1"),
                    ),
            );
            let output =
                crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project).unwrap();
            output.write_to_vfs("/project", &vfs).unwrap();
            let rebuilt = snapshot_from_vfs(
                &InstanceContext::default(),
                &vfs,
                Path::new("/project/default.project.json"),
            )
            .unwrap()
            .unwrap();
            let names: Vec<&str> = rebuilt
                .children
                .iter()
                .map(|child| child.name.as_ref())
                .collect();
            assert_eq!(names, ["Zed", "Data", "Alpha"], "{extension}");
            let metadata: serde_json::Value = crate::json::from_slice(
                &vfs.read(Path::new("/project/Source").join(&filename))
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(metadata["$schema"], "schema.json");
            assert!(metadata.get("children").is_none());
            assert_eq!(
                vfs.read("/project/Source/Alpha.luau").unwrap().as_slice(),
                b"return 1"
            );
            assert_eq!(
                vfs.read("/project/Source/Zed.luau").unwrap().as_slice(),
                b"return 2"
            );
        }
    }

    #[test]
    fn project_root_inline_materialization_preserves_nested_authored_ids() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for extension in ["json", "jsonc"] {
            for directories in [false, true] {
                let filename = format!("init.meta.{extension}");
                let (vfs, _, _) = directory_syncback_fixture(
                    VfsSnapshot::dir([(
                        filename,
                        VfsSnapshot::file(
                            r#"{
                        "$schema":"schema.json",
                        "children":[{"className":"Folder","name":"Data","id":"data-id",
                            "children":[{"className":"Folder","name":"Nested","id":"nested-id"}]}]
                    }"#,
                        ),
                    )]),
                    &serde_json::json!({"instancesAsDirectories": directories}).to_string(),
                );
                let mut first = None;
                for _ in 0..2 {
                    let project = crate::Project::load_exact(
                        &vfs,
                        Path::new("/project/default.project.json"),
                        Some("Test"),
                    )
                    .unwrap();
                    let mut tree = directory_syncback_tree(&vfs, &project);
                    let incoming = WeakDom::new(
                        InstanceBuilder::new("Folder")
                            .with_name("Test")
                            .with_child(
                                InstanceBuilder::new("Folder")
                                    .with_name("Data")
                                    .with_child(InstanceBuilder::new("Folder").with_name("Nested")),
                            )
                            .with_child(InstanceBuilder::new("Folder").with_name("Added")),
                    );
                    let output =
                        crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project)
                            .unwrap();
                    output.write_to_vfs("/project", &vfs).unwrap();
                    let rebuilt = snapshot_from_vfs(
                        &InstanceContext::default(),
                        &vfs,
                        Path::new("/project/default.project.json"),
                    )
                    .unwrap()
                    .unwrap();
                    let data = rebuilt
                        .children
                        .iter()
                        .find(|child| child.name == "Data")
                        .unwrap();
                    for (instance, id) in [(data, "data-id"), (&data.children[0], "nested-id")] {
                        assert_eq!(
                            instance
                                .metadata
                                .specified_id
                                .as_ref()
                                .map(ToString::to_string)
                                .as_deref(),
                            Some(id),
                            "{extension}, directories {directories}, {}",
                            instance.name
                        );
                    }
                    let files = vfs.lock().snapshot_tree(Path::new("/project")).unwrap();
                    if let Some(first) = &first {
                        assert_eq!(&files, first);
                    } else {
                        first = Some(files);
                    }
                }
            }
        }
    }

    #[test]
    fn project_root_inline_materialization_keeps_root_ids_across_carriers() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for class in ["Part", "Sound", "StringValue"] {
            let mut inline = serde_json::json!({"className":class,"name":"Data","id":"data-id"});
            if class == "StringValue" {
                inline["properties"] = serde_json::json!({"Value":"kept"});
            }
            let (vfs, _, _) = directory_syncback_fixture(
                VfsSnapshot::dir([(
                    "init.meta.json",
                    VfsSnapshot::file(
                        serde_json::to_vec(&serde_json::json!({"children":[inline]})).unwrap(),
                    ),
                )]),
                r#"{"instancesAsDirectories":false}"#,
            );
            let mut first = None;
            for _ in 0..2 {
                let project = crate::Project::load_exact(
                    &vfs,
                    Path::new("/project/default.project.json"),
                    Some("Test"),
                )
                .unwrap();
                let mut tree = directory_syncback_tree(&vfs, &project);
                let mut data = InstanceBuilder::new(class).with_name("Data");
                if class == "StringValue" {
                    data = data.with_property("Value", "kept");
                }
                let incoming = WeakDom::new(
                    InstanceBuilder::new("Folder")
                        .with_name("Test")
                        .with_child(data)
                        .with_child(InstanceBuilder::new("Folder").with_name("Added")),
                );
                let output =
                    crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project).unwrap();
                output.write_to_vfs("/project", &vfs).unwrap();
                let rebuilt = snapshot_from_vfs(
                    &InstanceContext::default(),
                    &vfs,
                    Path::new("/project/default.project.json"),
                )
                .unwrap()
                .unwrap();
                let data = rebuilt
                    .children
                    .iter()
                    .find(|child| child.name == "Data")
                    .unwrap();
                assert_eq!(
                    data.metadata
                        .specified_id
                        .as_ref()
                        .map(ToString::to_string)
                        .as_deref(),
                    Some("data-id"),
                    "{class}"
                );
                let files = vfs.lock().snapshot_tree(Path::new("/project")).unwrap();
                if let Some(first) = &first {
                    assert_eq!(&files, first);
                } else {
                    first = Some(files);
                }
            }
        }
    }

    #[test]
    fn project_root_inline_materialization_refuses_unrepresentable_nested_model_ids() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        let original = r#"{"children":[{"className":"Part","name":"Data","id":"data-id",
            "children":[{"className":"Folder","name":"Nested","id":"nested-id"}]}]}"#;
        let (vfs, project, _) = directory_syncback_fixture(
            VfsSnapshot::dir([("init.meta.json", VfsSnapshot::file(original))]),
            r#"{"instancesAsDirectories":false}"#,
        );
        let mut tree = directory_syncback_tree(&vfs, &project);
        let incoming = WeakDom::new(
            InstanceBuilder::new("Folder")
                .with_name("Test")
                .with_child(
                    InstanceBuilder::new("Part")
                        .with_name("Data")
                        .with_child(InstanceBuilder::new("Folder").with_name("Nested")),
                )
                .with_child(InstanceBuilder::new("Folder").with_name("Added")),
        );
        let error = crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project)
            .err()
            .expect("A model cannot silently discard nested filesystem-only identity.");
        assert!(
            format!("{error:#}").contains("nested inline identity"),
            "{error:#}"
        );
        assert_eq!(
            vfs.read("/project/Source/init.meta.json")
                .unwrap()
                .as_slice(),
            original.as_bytes()
        );
    }

    #[test]
    fn child_order_project_root_inline_migration_refuses_ignored_content() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for directories in [false, true] {
            for exclusion in [
                r#""ignoreTrees":["Data"]"#,
                r#""ignorePaths":["Source/Data*"]"#,
                r#""ignorePaths":["Source/init.meta.json"]"#,
            ] {
                let original = r#"{"children":[{"className":"Folder","name":"Data"}]}"#;
                let (vfs, project, _) = directory_syncback_fixture(
                    VfsSnapshot::dir([("init.meta.json", VfsSnapshot::file(original))]),
                    &format!(r#"{{"instancesAsDirectories":{directories},{exclusion}}}"#),
                );
                let mut tree = directory_syncback_tree(&vfs, &project);
                let incoming = WeakDom::new(
                    InstanceBuilder::new("Folder")
                        .with_name("Test")
                        .with_child(InstanceBuilder::new("Folder").with_name("Data"))
                        .with_child(InstanceBuilder::new("Folder").with_name("Added")),
                );
                assert!(
                    crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project).is_err(),
                    "directories {directories}, exclusion {exclusion}"
                );
                assert_eq!(
                    vfs.read("/project/Source/init.meta.json")
                        .unwrap()
                        .as_slice(),
                    original.as_bytes()
                );
            }
        }
    }

    #[test]
    fn ordinary_inline_migration_preserves_content_or_refuses_ignored_materialization() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for extension in ["json", "jsonc"] {
            for directories in [true, false] {
                for keep_metadata in [false, true] {
                    for (blocked, exclusion) in [
                        (false, serde_json::json!({})),
                        (
                            false,
                            serde_json::json!({"ignorePaths": ["Source/Elsewhere*"]}),
                        ),
                        (
                            false,
                            serde_json::json!({"ignoreTrees": ["Holder/DataElsewhere"]}),
                        ),
                        (
                            false,
                            serde_json::json!({"ignorePaths": ["Source/Holder/Data*", "!Source/Holder/Data*"]}),
                        ),
                        (
                            true,
                            serde_json::json!({"ignorePaths": ["Source/Holder/Data*"]}),
                        ),
                        (
                            true,
                            serde_json::json!({"ignorePaths": [if directories {
                                "Source/Holder/Data/Nested/init.meta.json"
                            } else {
                                "Source/Holder/Data/Nested.model.json"
                            }]}),
                        ),
                        (
                            true,
                            serde_json::json!({"ignorePaths": ["Source/Holder/init.meta.json"]}),
                        ),
                        (
                            true,
                            serde_json::json!({"ignorePaths": ["Source/Holder/init.meta.jsonc"]}),
                        ),
                        (true, serde_json::json!({"ignoreTrees": ["Holder/Data"]})),
                        (
                            true,
                            serde_json::json!({"ignoreTrees": ["Holder/Data/Nested"]}),
                        ),
                    ] {
                        let mut rules = exclusion.clone();
                        rules["instancesAsDirectories"] = directories.into();
                        let mut metadata = serde_json::json!({
                            "children": [{
                                "className": "BoolValue", "name": "Data", "id": "data-id",
                                "properties": {"Value": true},
                                "children": [{"className": "BoolValue", "name": "Nested",
                                    "properties": {"Value": true}}]
                            }]
                        });
                        if keep_metadata {
                            metadata["id"] = "holder-id".into();
                            metadata["properties"] = serde_json::json!({"Archivable": false});
                        }
                        let original =
                            format!("// Retain authored bytes on refusal.\n{metadata}\n");
                        let filename = format!("init.meta.{extension}");
                        let (vfs, project, recording) = directory_syncback_fixture(
                            VfsSnapshot::dir([(
                                "Holder",
                                VfsSnapshot::dir([(
                                    filename.as_str(),
                                    VfsSnapshot::file(original.as_bytes()),
                                )]),
                            )]),
                            &rules.to_string(),
                        );
                        let incoming = || {
                            let mut holder = InstanceBuilder::new("Folder").with_name("Holder");
                            if keep_metadata {
                                holder = holder.with_property("Archivable", false);
                            }
                            WeakDom::new(
                                InstanceBuilder::new("Folder").with_name("Test").with_child(
                                    holder
                                        .with_child(
                                            InstanceBuilder::new("BoolValue")
                                                .with_name("Data")
                                                .with_property("Value", true)
                                                .with_child(
                                                    InstanceBuilder::new("BoolValue")
                                                        .with_name("Nested")
                                                        .with_property("Value", true),
                                                ),
                                        )
                                        .with_child(
                                            InstanceBuilder::new("ModuleScript")
                                                .with_name("Worker")
                                                .with_property("Source", "return 7"),
                                        ),
                                ),
                            )
                        };
                        let before = vfs.snapshot_tree(Path::new("/project")).unwrap();
                        let mut tree = directory_syncback_tree(&vfs, &project);
                        recording.start();
                        let result =
                            crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project);
                        let calls = recording.stop();
                        let case = format!(
                            "{extension}, directories {directories}, metadata {keep_metadata}, {exclusion}"
                        );
                        if blocked {
                            let error = result.err().unwrap_or_else(|| {
                                panic!("Excluded inline materialization must refuse. {case}")
                            });
                            assert!(
                                format!("{error:#}").contains("Cannot materialize inline children"),
                                "{case}, {error:#}"
                            );
                            assert!(
                                calls.keys().all(|call| matches!(
                                    call.operation,
                                    "read" | "read_dir" | "metadata" | "exists" | "canonicalize"
                                )),
                                "{case}"
                            );
                            assert_eq!(
                                vfs.snapshot_tree(Path::new("/project")).unwrap(),
                                before,
                                "{case}"
                            );
                            continue;
                        }
                        result
                            .unwrap_or_else(|error| panic!("{case}, {error:#}"))
                            .write_to_vfs("/project", &vfs)
                            .unwrap();
                        let mut persisted = None;
                        for _ in 0..2 {
                            let rebuilt = snapshot_from_vfs(
                                &InstanceContext::default(),
                                &vfs,
                                Path::new("/project/default.project.json"),
                            )
                            .unwrap()
                            .unwrap();
                            let holder = &rebuilt.children[0];
                            assert_eq!(holder.name, "Holder", "{case}");
                            assert_eq!(holder.children.len(), 2, "{case}");
                            let data = &holder.children[0];
                            assert_eq!(data.name, "Data", "{case}");
                            assert_eq!(data.class_name, ustr("BoolValue"), "{case}");
                            assert_eq!(
                                data.properties[&ustr("Value")],
                                Variant::Bool(true),
                                "{case}"
                            );
                            assert_eq!(
                                data.metadata.specified_id.as_ref().unwrap().to_string(),
                                "data-id",
                                "{case}"
                            );
                            assert_eq!(data.children.len(), 1, "{case}");
                            assert_eq!(data.children[0].name, "Nested", "{case}");
                            assert_eq!(
                                data.children[0].properties[&ustr("Value")],
                                Variant::Bool(true),
                                "{case}"
                            );
                            assert_eq!(holder.children[1].name, "Worker", "{case}");
                            assert_eq!(
                                holder.children[1].properties[&ustr("Source")],
                                Variant::String("return 7".into()),
                                "{case}"
                            );
                            if keep_metadata {
                                assert_eq!(
                                    holder.metadata.specified_id.as_ref().unwrap().to_string(),
                                    "holder-id",
                                    "{case}"
                                );
                                assert_eq!(
                                    holder.properties[&ustr("Archivable")],
                                    Variant::Bool(false),
                                    "{case}"
                                );
                            }
                            let files = vfs.snapshot_tree(Path::new("/project")).unwrap();
                            if let Some(persisted) = &persisted {
                                assert_eq!(&files, persisted, "{case}");
                            } else {
                                persisted = Some(files);
                            }
                            let mut tree = directory_syncback_tree(&vfs, &project);
                            crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project)
                                .unwrap_or_else(|error| panic!("{case}, {error:#}"))
                                .write_to_vfs("/project", &vfs)
                                .unwrap();
                        }
                    }
                }
            }
        }
    }

    fn check_inline_rename_materialization(ignore_tree: &str, blocked: bool) {
        use rbx_dom_weak::{types::Attributes, InstanceBuilder, WeakDom};

        for extension in ["json", "jsonc"] {
            for directories in [true, false] {
                for class_name in ["BoolValue", "Part"] {
                    let metadata = serde_json::json!({
                        "id": "holder-id", "properties": {"Archivable": false},
                        "children": [{
                            "className": class_name, "name": "Data", "id": "data-id",
                            "attributes": {"Kept": true},
                            "children": [{"className": "BoolValue", "name": "Nested",
                                "properties": {"Value": true}}]
                        }]
                    });
                    let filename = format!("init.meta.{extension}");
                    let (vfs, project, recording) = directory_syncback_fixture(
                        VfsSnapshot::dir([(
                            "Holder",
                            VfsSnapshot::dir([(
                                filename.as_str(),
                                VfsSnapshot::file(format!(
                                    "// Preserve the complete owner on refusal.\n{metadata}\n"
                                )),
                            )]),
                        )]),
                        &serde_json::json!({
                            "instancesAsDirectories": directories,
                            "ignoreTrees": [ignore_tree]
                        })
                        .to_string(),
                    );
                    let incoming = || {
                        let mut attributes = Attributes::new();
                        attributes.insert("Kept".into(), Variant::Bool(true));
                        WeakDom::new(
                            InstanceBuilder::new("Folder").with_name("Test").with_child(
                                InstanceBuilder::new("Folder")
                                    .with_name("Holder")
                                    .with_property("Archivable", false)
                                    .with_child(
                                        InstanceBuilder::new(class_name)
                                            .with_name("RenamedData")
                                            .with_property("Attributes", attributes)
                                            .with_child(
                                                InstanceBuilder::new("BoolValue")
                                                    .with_name("Nested")
                                                    .with_property("Value", true),
                                            ),
                                    )
                                    .with_child(
                                        InstanceBuilder::new("ModuleScript")
                                            .with_name("Worker")
                                            .with_property("Source", "return 7"),
                                    ),
                            ),
                        )
                    };
                    let before = vfs.snapshot_tree(Path::new("/project")).unwrap();
                    let mut tree = directory_syncback_tree(&vfs, &project);
                    recording.start();
                    let result =
                        crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project);
                    let calls = recording.stop();
                    let case = format!(
                        "{extension}, directories {directories}, {class_name}, {ignore_tree}"
                    );
                    if blocked {
                        let error = result.err().unwrap_or_else(|| {
                            panic!("Rename into an ignored tree must refuse. {case}")
                        });
                        assert!(
                            format!("{error:#}").contains("Cannot materialize inline children"),
                            "{case}, {error:#}"
                        );
                        assert!(
                            calls.keys().all(|call| matches!(
                                call.operation,
                                "read" | "read_dir" | "metadata" | "exists" | "canonicalize"
                            )),
                            "{case}"
                        );
                        assert_eq!(
                            vfs.snapshot_tree(Path::new("/project")).unwrap(),
                            before,
                            "{case}"
                        );
                        continue;
                    }
                    result
                        .unwrap_or_else(|error| panic!("{case}, {error:#}"))
                        .write_to_vfs("/project", &vfs)
                        .unwrap();
                    let persisted = vfs.snapshot_tree(Path::new("/project")).unwrap();
                    for _ in 0..2 {
                        let rebuilt = snapshot_from_vfs(
                            &InstanceContext::default(),
                            &vfs,
                            Path::new("/project/default.project.json"),
                        )
                        .unwrap()
                        .unwrap();
                        let holder = &rebuilt.children[0];
                        assert_eq!(holder.name, "Holder", "{case}");
                        assert_eq!(
                            holder.metadata.specified_id.as_ref().unwrap().to_string(),
                            "holder-id",
                            "{case}"
                        );
                        assert_eq!(
                            holder.properties[&ustr("Archivable")],
                            Variant::Bool(false),
                            "{case}"
                        );
                        assert_eq!(holder.children.len(), 2, "{case}");
                        let data = &holder.children[0];
                        assert_eq!(data.name, "RenamedData", "{case}");
                        assert_eq!(data.class_name, ustr(class_name), "{case}");
                        assert_eq!(
                            data.metadata.specified_id.as_ref().unwrap().to_string(),
                            "data-id",
                            "{case}"
                        );
                        let Variant::Attributes(attributes) = &data.properties[&ustr("Attributes")]
                        else {
                            panic!("Renamed values must survive. {case}");
                        };
                        assert_eq!(attributes.get("Kept"), Some(&Variant::Bool(true)), "{case}");
                        assert_eq!(data.children.len(), 1, "{case}");
                        assert_eq!(data.children[0].name, "Nested", "{case}");
                        assert_eq!(
                            data.children[0].properties[&ustr("Value")],
                            Variant::Bool(true),
                            "{case}"
                        );
                        assert_eq!(holder.children[1].name, "Worker", "{case}");
                        assert_eq!(
                            holder.children[1].properties[&ustr("Source")],
                            Variant::String("return 7".into()),
                            "{case}"
                        );
                        let mut tree = directory_syncback_tree(&vfs, &project);
                        crate::syncback::syncback_loop(&vfs, &mut tree, incoming(), &project)
                            .unwrap_or_else(|error| panic!("{case}, {error:#}"))
                            .write_to_vfs("/project", &vfs)
                            .unwrap();
                        assert_eq!(
                            vfs.snapshot_tree(Path::new("/project")).unwrap(),
                            persisted,
                            "{case}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn ordinary_inline_rename_into_ignored_tree_refuses() {
        for ignored in ["Holder/RenamedData", "Holder/Renamed"] {
            check_inline_rename_materialization(ignored, true);
        }
    }

    #[test]
    fn ordinary_inline_rename_with_ignored_descendant_refuses() {
        for ignored in ["Holder/RenamedData/Nested", "Holder/RenamedData/Nest"] {
            check_inline_rename_materialization(ignored, true);
        }
    }

    #[test]
    fn ordinary_inline_rename_outside_ignored_trees_preserves_content() {
        for ignored in [
            "Holder/RenamedDataElsewhere",
            "Holder/RenamedData/NestedElsewhere",
        ] {
            check_inline_rename_materialization(ignored, false);
        }
    }

    #[test]
    fn child_order_project_mounted_initializers_keep_order_without_value_duplication() {
        use rbx_dom_weak::{types::Attributes, InstanceBuilder, WeakDom};

        for (initializer, class_name, property, contents, initial_contents) in [
            (
                "init.luau",
                "ModuleScript",
                "Source",
                "return 9",
                "return 0",
            ),
            (
                "init.csv",
                "LocalizationTable",
                "Contents",
                "[]",
                "Key,Source,Context,Example\n",
            ),
        ] {
            let (vfs, _, _) = directory_syncback_fixture(
                VfsSnapshot::dir([(initializer, VfsSnapshot::file(initial_contents))]),
                r#"{"instancesAsDirectories":true}"#,
            );
            let mut first_metadata = None;
            for _ in 0..2 {
                let project = crate::Project::load_exact(
                    &vfs,
                    Path::new("/project/default.project.json"),
                    Some("Test"),
                )
                .unwrap();
                let mut tree = directory_syncback_tree(&vfs, &project);
                let mut attributes = Attributes::new();
                attributes.insert("Captured".into(), Variant::String("initializer".into()));
                let incoming = WeakDom::new(
                    InstanceBuilder::new(class_name)
                        .with_name("Test")
                        .with_property(property, contents)
                        .with_property("Attributes", attributes)
                        .with_child(
                            InstanceBuilder::new("ModuleScript")
                                .with_name("Zed")
                                .with_property("Source", "return 1"),
                        )
                        .with_child(
                            InstanceBuilder::new("ModuleScript")
                                .with_name("Alpha")
                                .with_property("Source", "return 2"),
                        ),
                );
                let output =
                    crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project).unwrap();
                output.write_to_vfs("/project", &vfs).unwrap();
                let bytes = vfs.read("/project/Source/init.meta.json").unwrap();
                let metadata: serde_json::Value = crate::json::from_slice(&bytes).unwrap();
                assert_eq!(
                    metadata,
                    serde_json::json!({"childOrder":[{"file":"Zed.luau"},{"file":"Alpha.luau"}]}),
                    "{initializer}"
                );
                if let Some(first) = &first_metadata {
                    assert_eq!(&bytes, first);
                } else {
                    first_metadata = Some(bytes);
                }
                let rebuilt = snapshot_from_vfs(
                    &InstanceContext::default(),
                    &vfs,
                    Path::new("/project/default.project.json"),
                )
                .unwrap()
                .unwrap();
                let names: Vec<&str> = rebuilt
                    .children
                    .iter()
                    .map(|child| child.name.as_ref())
                    .collect();
                assert_eq!(names, ["Zed", "Alpha"], "{initializer}");
                assert_eq!(rebuilt.class_name, ustr(class_name));
                assert_eq!(
                    rebuilt.properties[&ustr(property)],
                    Variant::String(contents.into())
                );
                let saved: serde_json::Value =
                    crate::json::from_slice(&vfs.read("/project/default.project.json").unwrap())
                        .unwrap();
                assert_eq!(saved["tree"]["$attributes"]["Captured"], "initializer");
            }
        }
    }

    #[test]
    fn project_root_inline_migration_checks_exact_allocated_file_destinations() {
        use rbx_dom_weak::{types::Attributes, InstanceBuilder, WeakDom};

        for (class_name, excluded) in [
            ("Part", "Source/Data.rbxm"),
            ("Sound", "Source/Data.model.json"),
            ("StringValue", "Source/Data.txt"),
            ("StringValue", "Source/Data.meta.json"),
        ] {
            for blocked in [false, true] {
                let mut attributes = Attributes::new();
                attributes.insert("Kept".into(), Variant::Bool(true));
                let mut data = InstanceBuilder::new(class_name)
                    .with_name("Data")
                    .with_property("Attributes", attributes);
                let mut inline = serde_json::json!({
                    "className": class_name, "name": "Data", "attributes": {"Kept": true}
                });
                if class_name == "StringValue" {
                    data = data.with_property("Value", "retained");
                    inline["properties"] = serde_json::json!({"Value": "retained"});
                }
                let original = serde_json::json!({"children": [inline]}).to_string();
                let ignore_paths = if blocked { vec![excluded] } else { Vec::new() };
                let (vfs, project, _) = directory_syncback_fixture(
                    VfsSnapshot::dir([("init.meta.json", VfsSnapshot::file(original.as_bytes()))]),
                    &serde_json::json!({"instancesAsDirectories": false, "ignorePaths": ignore_paths}).to_string(),
                );
                let mut tree = directory_syncback_tree(&vfs, &project);
                let incoming = WeakDom::new(
                    InstanceBuilder::new("Folder")
                        .with_name("Test")
                        .with_child(data)
                        .with_child(InstanceBuilder::new("Folder").with_name("Added")),
                );
                let result = crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project);
                if blocked {
                    let error = result.err().expect("Excluded materialization must refuse.");
                    assert!(
                        format!("{error:#}").contains("Cannot materialize inline children"),
                        "{class_name}, {excluded}, {error:#}"
                    );
                    assert_eq!(
                        vfs.read("/project/Source/init.meta.json")
                            .unwrap()
                            .as_slice(),
                        original.as_bytes()
                    );
                } else {
                    result.unwrap().write_to_vfs("/project", &vfs).unwrap();
                    let rebuilt = snapshot_from_vfs(
                        &InstanceContext::default(),
                        &vfs,
                        Path::new("/project/default.project.json"),
                    )
                    .unwrap()
                    .unwrap();
                    let data = rebuilt
                        .children
                        .iter()
                        .find(|child| child.name == "Data")
                        .unwrap();
                    let Variant::Attributes(attributes) = &data.properties[&ustr("Attributes")]
                    else {
                        panic!("Materialized attributes must survive.")
                    };
                    assert_eq!(attributes.get("Kept"), Some(&Variant::Bool(true)));
                    if class_name == "StringValue" {
                        assert_eq!(
                            data.properties[&ustr("Value")],
                            Variant::String("retained".into())
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn child_order_scoped_inline_rewrites_preserve_permutations_and_file_slots() {
        use crate::syncback::syncback_instance;
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for extension in ["json", "jsonc"] {
            for (incoming_names, expected_names) in [
                (vec!["C", "A", "B"], vec!["C", "Zed", "A", "Alpha", "B"]),
                (vec!["A", "B"], vec!["Zed", "A", "Alpha", "B"]),
                (vec!["C", "B"], vec!["C", "Zed", "Alpha", "B"]),
                (vec!["C", "A"], vec!["C", "Zed", "A", "Alpha"]),
                (vec!["B", "C", "A"], vec!["B", "Zed", "C", "Alpha", "A"]),
                (
                    vec!["C", "A", "B", "D"],
                    vec!["C", "Zed", "A", "Alpha", "B", "D"],
                ),
                (vec![], vec!["Zed", "Alpha"]),
            ] {
                let filename = format!("init.meta.{extension}");
                let (vfs, project, _) = directory_syncback_fixture(
                    VfsSnapshot::dir([(
                        "Holder",
                        VfsSnapshot::dir([
                            ("Zed.luau".to_owned(), VfsSnapshot::file("return 1")),
                            ("Alpha.luau".to_owned(), VfsSnapshot::file("return 2")),
                            (
                                filename.clone(),
                                VfsSnapshot::file(
                                    r#"{
                                    "id":"holder-id", "$schema":"schema.json",
                                    "children":[
                                        {"className":"Folder","name":"A","id":"id-a"},
                                        {"className":"Folder","name":"B","id":"id-b"},
                                        {"className":"Folder","name":"C","id":"id-c"}
                                    ],
                                    "childOrder":[
                                        {"inline":2},{"file":"Zed.luau"},{"inline":0},
                                        {"file":"Alpha.luau"},{"inline":1}
                                    ]
                                }"#,
                                ),
                            ),
                        ]),
                    )]),
                    r#"{"instancesAsDirectories":true}"#,
                );
                let path = Path::new("/project/Source/Holder");
                let mut first_bytes = None;
                for pass in 0..2 {
                    let tree = directory_syncback_tree(&vfs, &project);
                    let holder = tree.root().children()[0];
                    let expected = FsSnapshot::capture_file_contents(
                        &tree.get_metadata(holder).unwrap().relevant_paths,
                        &vfs,
                    )
                    .unwrap();
                    let mut root = InstanceBuilder::new("Folder")
                        .with_name("Holder")
                        .with_property("Archivable", false);
                    for name in &incoming_names {
                        root = root.with_child(InstanceBuilder::new("Folder").with_name(*name));
                    }
                    let output =
                        syncback_instance(&vfs, &tree, &project, holder, WeakDom::new(root))
                            .unwrap();
                    output
                        .write_single_file_to_vfs(project.folder_location(), &vfs, &expected)
                        .unwrap();
                    let rebuilt = snapshot_from_vfs(&InstanceContext::default(), &vfs, path)
                        .unwrap()
                        .unwrap();
                    let names: Vec<&str> = rebuilt
                        .children
                        .iter()
                        .map(|child| child.name.as_ref())
                        .collect();
                    assert_eq!(
                        names, expected_names,
                        "{extension}, {incoming_names:?}, pass {pass}"
                    );
                    for child in &rebuilt.children {
                        if incoming_names.contains(&child.name.as_ref()) && child.name != "D" {
                            let expected_id = format!("id-{}", child.name.to_lowercase());
                            assert_eq!(
                                child.metadata.specified_id.as_ref().unwrap().to_string(),
                                expected_id
                            );
                        }
                    }
                    let bytes = vfs.read(path.join(&filename)).unwrap();
                    let metadata: serde_json::Value = crate::json::from_slice(&bytes).unwrap();
                    assert_eq!(metadata["id"], "holder-id");
                    assert_eq!(metadata["$schema"], "schema.json");
                    assert_eq!(
                        metadata["children"]
                            .as_array()
                            .map(|children| children
                                .iter()
                                .map(|child| child["name"].as_str().unwrap())
                                .collect::<Vec<_>>())
                            .unwrap_or_default(),
                        incoming_names
                    );
                    if let Some(first) = &first_bytes {
                        assert_eq!(&bytes, first);
                    } else {
                        first_bytes = Some(bytes);
                    }
                    assert_eq!(
                        vfs.read(path.join("Zed.luau")).unwrap().as_slice(),
                        b"return 1"
                    );
                    assert_eq!(
                        vfs.read(path.join("Alpha.luau")).unwrap().as_slice(),
                        b"return 2"
                    );
                }
            }
        }
    }

    #[test]
    fn child_order_scoped_inline_writes_keep_file_selectors_and_jsonc() {
        use crate::syncback::syncback_instance;
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        let order = serde_json::json!([
            {"file": "Zed.luau"}, {"inline": 0}, {"file": "Alpha.luau"}
        ]);
        let (vfs, project, _) = directory_syncback_fixture(
            VfsSnapshot::dir([(
                "Holder",
                VfsSnapshot::dir([
                    ("Zed.luau", VfsSnapshot::file("return 1")),
                    ("Alpha.luau", VfsSnapshot::file("return 2")),
                    (
                        "init.meta.jsonc",
                        VfsSnapshot::file(
                            serde_json::to_string(&serde_json::json!({
                                "id": "holder-id", "$schema": "schema.json",
                                "childOrder": order,
                                "children": [{"className": "Folder", "name": "Inline", "id": "inline-id"}]
                            }))
                            .unwrap(),
                        ),
                    ),
                ]),
            )]),
            r#"{"instancesAsDirectories":true}"#,
        );
        let tree = directory_syncback_tree(&vfs, &project);
        let holder = tree.root().children()[0];
        let expected = FsSnapshot::capture_file_contents(
            &tree.get_metadata(holder).unwrap().relevant_paths,
            &vfs,
        )
        .unwrap();
        let incoming = WeakDom::new(
            InstanceBuilder::new("Folder")
                .with_name("Holder")
                .with_child(InstanceBuilder::new("Folder").with_name("Inline")),
        );
        let output = syncback_instance(&vfs, &tree, &project, holder, incoming).unwrap();
        output
            .write_single_file_to_vfs(project.folder_location(), &vfs, &expected)
            .unwrap();
        let path = Path::new("/project/Source/Holder");
        assert!(!vfs.exists(path.join("init.meta.json")).unwrap());
        let saved: serde_json::Value =
            crate::json::from_slice(&vfs.read(path.join("init.meta.jsonc")).unwrap()).unwrap();
        assert_eq!(saved["childOrder"], order);
        assert_eq!(saved["$schema"], "schema.json");
        assert_eq!(saved["id"], "holder-id");
        assert_eq!(saved["children"][0]["id"], "inline-id");
        assert_eq!(
            vfs.read(path.join("Zed.luau")).unwrap().as_slice(),
            b"return 1"
        );
        let rebuilt = snapshot_from_vfs(&InstanceContext::default(), &vfs, path)
            .unwrap()
            .unwrap();
        let names: Vec<&str> = rebuilt
            .children
            .iter()
            .map(|child| child.name.as_ref())
            .collect();
        assert_eq!(names, ["Zed", "Inline", "Alpha"]);
    }

    #[test]
    fn relayout_releases_only_exact_paired_sidecars() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        let model = WeakDom::new(InstanceBuilder::new("Model").with_name("Twin"));
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &model, &[model.root_ref()]).unwrap();
        for extension in ["json", "jsonc"] {
            for (source_stem, ownership, directories) in [
                ("Twin", "paired"),
                ("TWIN", "paired"),
                ("TWIN", "case-variant"),
                ("TWIN", "shared"),
            ]
            .into_iter()
            .flat_map(|(stem, owner)| {
                [false, true].map(move |directories| (stem, owner, directories))
            }) {
                let mut entries = vec![
                    (
                        format!("{source_stem}.rbxm"),
                        VfsSnapshot::file(bytes.clone()),
                    ),
                    (
                        format!("{source_stem}.meta.{extension}"),
                        VfsSnapshot::file(r#"{"id":"paired-owner","name":"Twin"}"#),
                    ),
                ];
                if ownership == "case-variant" {
                    entries.push((
                        format!("Twin.meta.{extension}"),
                        VfsSnapshot::file(r#"{"id":"unrelated-owner"}"#),
                    ));
                } else if ownership == "shared" {
                    // Both sources read the exact same sidecar, but only the
                    // paired model justifies releasing its old representation.
                    entries.push(("TWIN.luau".to_owned(), VfsSnapshot::file("return 1")));
                }
                let (vfs, project, recording) = directory_syncback_fixture(
                    VfsSnapshot::dir(entries),
                    &format!(
                        r#"{{"instancesAsDirectories":{directories},"modelTrees":[{{"pattern":"Twin","format":"rbxmx"}}]}}"#
                    ),
                );
                let before = vfs.snapshot_tree(Path::new("/project")).unwrap();
                let mut tree = directory_syncback_tree(&vfs, &project);
                let incoming = WeakDom::new(
                    InstanceBuilder::new("Folder")
                        .with_name("Test")
                        .with_child(InstanceBuilder::new("Model").with_name("Twin")),
                );
                recording.start();
                let staged = crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project);
                if ownership != "paired" {
                    let error = staged.err().unwrap_or_else(|| panic!(
                        "An unrelated or shared sidecar must block relayout for {source_stem}, {ownership}, directory mode {directories}, {extension}"
                    ));
                    assert!(
                        error
                            .to_string()
                            .contains("another source owns its destination")
                            || (!directories
                                && ownership == "shared"
                                && error.to_string().contains("duplicated on the file system")),
                        "{error:#}"
                    );
                    assert_eq!(vfs.snapshot_tree(Path::new("/project")).unwrap(), before);
                    assert!(recording.stop().keys().all(|call| matches!(
                        call.operation,
                        "read"
                            | "read_dir"
                            | "metadata"
                            | "exists"
                            | "canonicalize"
                            | "snapshot_tree"
                    )));
                } else {
                    staged.unwrap().write_to_vfs("/project", &vfs).unwrap();
                    let reloaded = directory_syncback_tree(&vfs, &project);
                    let child = reloaded
                        .get_instance(reloaded.root().children()[0])
                        .unwrap();
                    assert_eq!(child.name(), "Twin");
                    assert_eq!(child.metadata().middleware, Some(Middleware::Rbxmx));
                    assert_eq!(
                        child.metadata().specified_id.as_ref().unwrap().to_string(),
                        "paired-owner"
                    );
                }
            }
        }
    }

    #[test]
    fn default_layout_class_replacements_use_fresh_localization_initializers() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for old_class in ["LocalizationTable", "Folder"] {
            let new_class = if old_class == "Folder" {
                "LocalizationTable"
            } else {
                "Folder"
            };
            let temp = tempfile::tempdir().unwrap();
            let root = dunce::canonicalize(temp.path()).unwrap();
            let vfs = Vfs::new_default().unwrap();
            vfs.set_watch_enabled(false);
            vfs.create_dir_all(root.join("Source/Holder/Table/Child"))
                .unwrap();
            if old_class == "LocalizationTable" {
                vfs.write(
                    root.join("Source/Holder/Table/init.csv"),
                    "Key,Source\nhello,Hello\n",
                )
                .unwrap();
            }
            let project_path = root.join("default.project.json");
            vfs.write(
                &project_path,
                r#"{"name":"Test","tree":{"$path":"Source"}}"#,
            )
            .unwrap();
            let project = crate::Project::load_exact(&vfs, &project_path, Some("Test")).unwrap();
            for _ in 0..2 {
                let mut tree = directory_syncback_tree(&vfs, &project);
                let mut child = InstanceBuilder::new(new_class)
                    .with_name("Table")
                    .with_child(InstanceBuilder::new("Folder").with_name("Child"));
                if new_class == "LocalizationTable" {
                    child = child.with_property("Contents", "[]");
                }
                let incoming = WeakDom::new(
                    InstanceBuilder::new("Folder").with_name("Test").with_child(
                        InstanceBuilder::new("Folder")
                            .with_name("Holder")
                            .with_child(child),
                    ),
                );
                let staged =
                    crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project).unwrap();
                staged.write_to_vfs(&root, &vfs).unwrap();
                let reloaded = directory_syncback_tree(&vfs, &project);
                let holder = reloaded
                    .get_instance(reloaded.root().children()[0])
                    .unwrap();
                assert_eq!(holder.children().len(), 1);
                let child = reloaded.get_instance(holder.children()[0]).unwrap();
                assert_eq!(child.class_name(), ustr(new_class));
                assert_eq!(child.children().len(), 1);
                assert_eq!(
                    vfs.metadata(root.join("Source/Holder/Table/init.csv"))
                        .with_not_found()
                        .unwrap()
                        .is_some(),
                    new_class == "LocalizationTable"
                );
                assert_eq!(
                    child.metadata().middleware,
                    Some(if new_class == "Folder" {
                        Middleware::Dir
                    } else {
                        Middleware::CsvDir
                    })
                );
            }
        }
    }

    #[test]
    fn case_variant_json_relayout_removes_only_the_actual_old_sidecar() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        let (vfs, project, _) = directory_syncback_fixture(
            VfsSnapshot::dir([
                (
                    "ROOT.model.json",
                    VfsSnapshot::file(r#"{"className":"Model"}"#),
                ),
                (
                    "ROOT.meta.jsonc",
                    VfsSnapshot::file(r#"{"id":"root-owner","name":"Root"}"#),
                ),
            ]),
            r#"{"instancesAsDirectories":true,"modelTrees":[{"pattern":"Root","format":"rbxm"}]}"#,
        );
        for _ in 0..2 {
            let mut tree = directory_syncback_tree(&vfs, &project);
            let incoming = WeakDom::new(
                InstanceBuilder::new("Folder")
                    .with_name("Test")
                    .with_child(InstanceBuilder::new("Model").with_name("Root")),
            );
            let staged =
                crate::syncback::syncback_loop(&vfs, &mut tree, incoming, &project).unwrap();
            staged.write_to_vfs("/project", &vfs).unwrap();
            let mut names: Vec<_> = vfs
                .read_dir("/project/Source")
                .unwrap()
                .map(|entry| entry.unwrap().path().file_name().unwrap().to_owned())
                .collect();
            names.sort();
            assert_eq!(names, ["Root.meta.json", "Root.rbxm"]);
            let reloaded = directory_syncback_tree(&vfs, &project);
            let child = reloaded
                .get_instance(reloaded.root().children()[0])
                .unwrap();
            assert_eq!(
                child.metadata().specified_id.as_ref().unwrap().to_string(),
                "root-owner"
            );
        }
    }

    fn names(children: &[InstanceSnapshot]) -> Vec<(String, String)> {
        children
            .iter()
            .map(|child| (child.name.to_string(), child.class_name.to_string()))
            .collect()
    }

    fn numbered(items: &[(u64, &str, &str)]) -> Vec<(u64, InstanceSnapshot)> {
        items
            .iter()
            .map(|(number, name, class)| {
                (
                    *number,
                    InstanceSnapshot::new().name(*name).class_name(*class),
                )
            })
            .collect()
    }

    #[test]
    fn replacement_stems_keep_exact_ordinals_or_report_ownership_conflicts() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for name in ["Twin", "twin", "Twin.__100", "Odd?.__100"] {
            for middleware in [
                Middleware::Dir,
                Middleware::Rbxm,
                Middleware::Rbxmx,
                Middleware::JsonModel,
            ] {
                let dom = WeakDom::new(InstanceBuilder::new("Folder").with_name(name));
                let base = sanitize_stem(name, "Folder");
                for number in [1, 3, 8, u64::MAX] {
                    let expected = if number == 1 {
                        base.clone()
                    } else {
                        format!("{base}.__{number}")
                    };
                    assert_eq!(
                        replacement_directory_stem(dom.root(), middleware, number, &HashSet::new())
                            .unwrap(),
                        expected
                    );
                    let extensions: &[&str] = match middleware {
                        Middleware::Dir => &[""],
                        Middleware::Rbxm => &[".rbxm", ".meta.json", ".meta.jsonc"],
                        Middleware::Rbxmx => &[".rbxmx", ".meta.json", ".meta.jsonc"],
                        Middleware::JsonModel => &[".model.json", ".meta.json", ".meta.jsonc"],
                        _ => unreachable!(),
                    };
                    for extension in extensions {
                        let reserved =
                            HashSet::from([format!("{expected}{extension}").to_lowercase()]);
                        let error =
                            replacement_directory_stem(dom.root(), middleware, number, &reserved)
                                .unwrap_err();
                        assert!(error
                            .downcast_ref::<crate::syncback::OwnershipConflict>()
                            .is_some());
                    }
                }
            }
        }
    }

    #[test]
    fn duplicate_siblings_go_back_in_numbered_order() {
        // `Twin.__2/` has a key before `Twin.luau`, listing the second Twin first.
        let ordered = order_duplicate_siblings(numbered(&[
            (1, "Alpha", "Folder"),
            (2, "Twin", "Folder"),
            (1, "Twin", "ModuleScript"),
            (1, "Zeta", "Folder"),
        ]));
        assert_eq!(
            names(&ordered),
            [
                ("Alpha".into(), "Folder".into()),
                ("Twin".into(), "ModuleScript".into()),
                ("Twin".into(), "Folder".into()),
                ("Zeta".into(), "Folder".into()),
            ]
        );
    }

    #[test]
    fn duplicate_siblings_are_grouped_regardless_of_case() {
        let ordered = order_duplicate_siblings(numbered(&[
            (3, "twin", "Part"),
            (1, "Other", "Folder"),
            (1, "Twin", "Part"),
            (2, "TWIN", "Part"),
        ]));
        let order: Vec<_> = names(&ordered).into_iter().map(|(name, _)| name).collect();
        assert_eq!(order, ["Twin", "Other", "TWIN", "twin"]);
    }

    #[test]
    fn unique_children_keep_their_order() {
        for count in 0..5 {
            let items: Vec<_> = (0..count)
                .map(|i| (1, ["E", "D", "C", "B", "A"][i], "Folder"))
                .collect();
            let ordered = order_duplicate_siblings(numbered(&items));
            let order: Vec<_> = names(&ordered).into_iter().map(|(name, _)| name).collect();
            let expected: Vec<_> = items.iter().map(|(_, name, _)| name.to_string()).collect();
            assert_eq!(order, expected);
        }
    }

    fn keys(items: &[(&'static str, &'static str)]) -> Vec<(&'static str, Ustr)> {
        items
            .iter()
            .map(|(name, class)| (*name, ustr(class)))
            .collect()
    }

    #[test]
    fn pairing_prefers_position_then_name_then_renames() {
        let old = keys(&[
            ("A", "Part"),
            ("B", "Part"),
            ("C", "Folder"),
            ("Old", "Part"),
        ]);
        let new = keys(&[
            ("B", "Part"),
            ("A", "Part"),
            ("C", "Folder"),
            ("New", "Part"),
        ]);
        // C keeps its slot, A and B find each other by name, and Old is renamed.
        assert_eq!(
            pair_indices(&new, &old),
            [Some(1), Some(0), Some(2), Some(3)]
        );
        // A class change is never treated as a rename.
        let old = keys(&[("X", "Part")]);
        let new = keys(&[("Y", "Folder")]);
        assert_eq!(pair_indices(&new, &old), [None]);
    }

    #[test]
    fn pairing_keeps_duplicates_in_order() {
        let old = keys(&[
            ("A", "Part"),
            ("B", "Part"),
            ("Model", "Model"),
            ("Model", "Model"),
        ]);
        let new = keys(&[("Model", "Model"), ("Model", "Model")]);
        // Neither Model kept its slot, so each takes the next remaining one in order.
        assert_eq!(pair_indices(&new, &old), [Some(2), Some(3)]);
    }

    #[test]
    fn directory_pairing_keeps_legacy_duplicates_in_sibling_order() {
        let old = keys(&[
            ("Twin", "Folder"),
            ("Twin", "ModuleScript"),
            ("Twin", "Folder"),
            ("Twin", "ModuleScript"),
        ]);
        let new = keys(&[
            ("Unrelated", "Folder"),
            ("Twin", "Folder"),
            ("Twin", "ModuleScript"),
            ("Twin", "Folder"),
            ("Twin", "ModuleScript"),
            ("Twin", "Folder"),
        ]);
        assert_eq!(
            pair_directory_indices(&new, &old),
            [None, Some(0), Some(1), Some(2), Some(3), None]
        );
    }

    #[test]
    fn directory_pairing_follows_name_and_class_without_position_preference() {
        let old = keys(&[
            ("Other", "Folder"),
            ("Twin", "Folder"),
            ("Twin", "ModuleScript"),
            ("Twin", "Folder"),
        ]);
        let new = keys(&[
            ("Twin", "Folder"),
            ("Twin", "Folder"),
            ("Other", "Folder"),
            ("Twin", "ModuleScript"),
        ]);
        assert_eq!(
            pair_directory_indices(&new, &old),
            [Some(1), Some(3), Some(0), Some(2)]
        );
    }

    #[test]
    fn directory_pairing_never_takes_another_name_or_class_metadata() {
        let old = keys(&[("Twin", "Folder"), ("Other", "ModuleScript")]);
        let new = keys(&[("Twin", "ModuleScript"), ("Other", "Folder")]);
        assert_eq!(pair_directory_indices(&new, &old), [None, None]);
    }

    #[test]
    fn directory_replacements_require_unconsumed_same_name_same_path_ownership() {
        let old = keys(&[
            ("Twin", "Folder"),
            ("Twin", "Configuration"),
            ("Other", "Folder"),
        ]);
        let new = keys(&[("Twin", "Model"), ("Twin", "Tool"), ("Wrong", "Model")]);
        let paths = ["twin", "twin.__2", "other"].map(String::from);
        let mut pairs = pair_directory_indices(&new, &old);
        pair_directory_replacements(&new, &old, &paths, &paths, &mut pairs);
        assert_eq!(pairs, [Some(0), Some(1), None]);

        // Reordering changed classes still follows exact paths, not old class queues.
        let reordered = keys(&[("Twin", "Tool"), ("Twin", "Model"), ("Other", "Model")]);
        let mut pairs = pair_directory_indices(&reordered, &old);
        pair_directory_replacements(&reordered, &old, &paths, &paths, &mut pairs);
        assert_eq!(pairs, [Some(0), Some(1), Some(2)]);

        // Sparse legacy paths do not justify lending metadata by name alone.
        let sparse = ["twin~3", "twin~8", "other"].map(String::from);
        let mut pairs = pair_directory_indices(&new, &old);
        pair_directory_replacements(&new, &old, &paths, &sparse, &mut pairs);
        assert_eq!(pairs, [None, None, None]);
    }

    #[test]
    fn directory_replacements_do_not_steal_paired_or_retained_destinations() {
        let old = keys(&[("Twin", "Folder"), ("Twin", "Model")]);
        let new = keys(&[("Twin", "Model"), ("Twin", "Tool")]);
        let old_paths = ["twin", "twin.__2"].map(String::from);
        let outputs = ["twin.__2", "twin.__2"].map(String::from);
        let mut pairs = pair_directory_indices(&new, &old);
        pair_directory_replacements(&new, &old, &outputs, &old_paths, &mut pairs);
        assert_eq!(pairs, [Some(1), None]);

        // The first old source is consumed even when a relayout moves its output.
        let new = keys(&[("Twin", "Folder"), ("Twin", "Tool")]);
        let outputs = ["elsewhere", "twin"].map(String::from);
        let mut pairs = pair_directory_indices(&new, &old);
        pair_directory_replacements(&new, &old, &outputs, &old_paths, &mut pairs);
        assert_eq!(pairs, [Some(0), None]);
    }

    #[test]
    fn directory_replacements_reject_ambiguous_physical_metadata() {
        let old = keys(&[("Twin", "Folder"), ("Twin", "Configuration")]);
        let new = keys(&[("Twin", "Model")]);
        let mut pairs = pair_directory_indices(&new, &old);
        pair_directory_replacements(
            &new,
            &old,
            &["twin".into()],
            &["twin".into(), "twin".into()],
            &mut pairs,
        );
        assert_eq!(pairs, [None]);

        let new = keys(&[("Twin", "Folder"), ("Twin", "Model")]);
        let mut pairs = pair_directory_indices(&new, &old);
        pair_directory_replacements(
            &new,
            &old,
            &["elsewhere".into(), "twin".into()],
            &["twin".into(), "twin".into()],
            &mut pairs,
        );
        assert_eq!(pairs, [Some(0), None]);
    }

    #[test]
    fn directory_replacements_follow_only_justified_normalized_renames() {
        for (before, after, path) in [("Twin", "twin", "twin.luau"), ("a?", "a*", "a_.luau")] {
            let old = keys(&[(before, "ModuleScript")]);
            let new = keys(&[(after, "ModuleScript")]);
            let mut pairs = pair_directory_indices(&new, &old);
            pair_directory_replacements(&new, &old, &[path.into()], &[path.into()], &mut pairs);
            assert_eq!(pairs, [Some(0)]);
        }

        let old = keys(&[("Twin", "ModuleScript"), ("Twin", "ModuleScript")]);
        let new = keys(&[("twin", "ModuleScript"), ("Twin", "ModuleScript")]);
        let mut pairs = pair_directory_indices(&new, &old);
        pair_directory_replacements(
            &new,
            &old,
            &["twin.luau".into(), "twin.luau".into()],
            &["twin.luau".into(), "twin~8.luau".into()],
            &mut pairs,
        );
        assert_eq!(pairs, [None, Some(0)]);

        let old = keys(&[("a?", "Folder"), ("a*", "Folder")]);
        let new = keys(&[("a:", "Folder")]);
        let mut pairs = pair_directory_indices(&new, &old);
        pair_directory_replacements(
            &new,
            &old,
            &["a_".into()],
            &["a_".into(), "a_".into()],
            &mut pairs,
        );
        assert_eq!(pairs, [None]);
    }

    #[test]
    fn directory_append_stems_respect_sparse_floors_pending_paths_and_exhaustion() {
        use rbx_dom_weak::{InstanceBuilder, WeakDom};

        for name in ["Twin", "twin", "TWIN", "Twin.__100"] {
            let dom = WeakDom::new(InstanceBuilder::new("ModuleScript").with_name(name));
            let base = sanitize_stem(name, "ModuleScript");
            let reserved = HashSet::from([
                format!("{base}.__9.meta.json").to_lowercase(),
                format!("{base}.__10.meta.jsonc").to_lowercase(),
                format!("{base}.__11.luau").to_lowercase(),
            ]);
            assert_eq!(
                appended_directory_stem(dom.root(), Middleware::ModuleScript, 8, &reserved)
                    .unwrap(),
                format!("{}.__12", sanitize_stem(name, "ModuleScript"))
            );
            assert!(appended_directory_stem(
                dom.root(),
                Middleware::ModuleScript,
                u64::MAX,
                &reserved
            )
            .is_err());
        }
        let dom = WeakDom::new(InstanceBuilder::new("Folder").with_name("Twin"));
        assert_eq!(
            appended_directory_stem(dom.root(), Middleware::Dir, u64::MAX - 1, &HashSet::new())
                .unwrap(),
            format!("Twin.__{}", u64::MAX)
        );
        assert!(appended_directory_stem(
            dom.root(),
            Middleware::Dir,
            u64::MAX - 1,
            &HashSet::from([format!("twin.__{}", u64::MAX)])
        )
        .is_err());
    }

    #[test]
    fn directory_pairing_preserves_canonical_script_migration_allocation() {
        let old = keys(&[
            ("Effect", "LocalScript"),
            ("Effect", "LocalScript"),
            ("Twin", "ModuleScript"),
            ("Twin", "ModuleScript"),
        ]);
        let new = old.clone();
        let old_paths = [
            "effect.client.luau",
            "effect.local.luau",
            "twin.luau",
            "twin~3.luau",
        ]
        .map(String::from);
        let new_paths = [
            "effect.local.luau",
            "effect.__2.local.luau",
            "twin.luau",
            "twin.__2.luau",
        ]
        .map(String::from);
        let mut pairs = pair_directory_indices(&new, &old);
        let migrating = HashSet::from([("Effect", ustr("LocalScript"))]);
        pair_script_migration_indices(&new, &old, &new_paths, &old_paths, &migrating, &mut pairs);
        assert_eq!(pairs, [Some(1), None, Some(2), Some(3)]);
    }

    #[test]
    fn directory_layout_changes_displace_only_conflicting_retained_sources() {
        let fresh = ["fx.rbxm", "fx.rbxm.__2", "third", "safe"].map(String::from);
        let kept = [
            None,
            Some("fx.rbxm".into()),
            Some("fx.rbxm.__2".into()),
            Some("safe~8".into()),
        ];
        assert_eq!(
            directory_fresh_outputs(&fresh, &kept, &[true, false, false, false]),
            [true, true, true, false]
        );
        assert_eq!(
            directory_fresh_outputs(&fresh, &kept, &[false; 4]),
            [true, false, false, false]
        );
        let kept = fresh.iter().cloned().map(Some).collect::<Vec<_>>();
        assert_eq!(
            directory_fresh_outputs(&fresh, &kept, &[false; 4]),
            [false; 4]
        );
        // Merely sharing another sibling's freshly allocated stem is harmless
        // when both old sources can stay where they are.
        let kept = [
            Some("fx.rbxm.__2".into()),
            Some("fx.rbxm".into()),
            Some("third~8".into()),
            Some("safe".into()),
        ];
        assert_eq!(
            directory_fresh_outputs(&fresh, &kept, &[false; 4]),
            [false; 4]
        );
    }

    /// Large folders of identical children are common in maps, so pairing must
    /// stay linear rather than rescanning the old children for each new one.
    #[test]
    fn pairing_large_duplicate_groups_stays_linear() {
        let old: Vec<_> = (0..200_000).map(|_| ("Part", ustr("Part"))).collect();
        let mut new = vec![("Moved", ustr("Folder"))];
        new.extend(old.iter().copied());
        let pairs = pair_indices(&new, &old);
        // Slots that still line up keep their pair, and the one Part pushed past
        // the end takes the only old Part left.
        assert_eq!(pairs[0], None);
        assert!((1..old.len()).all(|index| pairs[index] == Some(index)));
        assert_eq!(pairs[old.len()], Some(0));
    }

    /// Two-way sync removing the last inline child must still rewrite the
    /// metadata, as a single-file write, without staging a `.gitkeep`.
    #[test]
    fn removing_the_last_inline_child_rewrites_the_metadata() {
        use crate::{
            project::Project,
            snapshot::RojoTree,
            syncback::{syncback_instance, FsSnapshot},
        };
        use std::path::PathBuf;

        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot(
            "/project",
            VfsSnapshot::dir([
                (
                    "default.project.json",
                    VfsSnapshot::file(
                        r#"{"name":"Test","tree":{"$className":"Folder"},"syncbackRules":{"instancesAsDirectories":true}}"#,
                    ),
                ),
                (
                    "Holder",
                    VfsSnapshot::dir([(
                        "init.meta.json",
                        VfsSnapshot::file(
                            r#"{"children":[{"className":"Folder","name":"Child"}]}"#,
                        ),
                    )]),
                ),
            ]),
        )
        .unwrap();
        let vfs = Vfs::new(imfs);
        vfs.set_watch_enabled(false);
        let project = Project::load_exact(
            &vfs,
            &PathBuf::from("/project/default.project.json"),
            Some("Test"),
        )
        .unwrap();
        let holder = snapshot_from_vfs(&InstanceContext::new(), &vfs, Path::new("/project/Holder"))
            .unwrap()
            .unwrap();
        assert_eq!(holder.children.len(), 1);
        let tree = RojoTree::new(InstanceSnapshot::new().name("Root").children(vec![holder]));
        let holder_id = tree.root().children()[0];
        let expected = FsSnapshot::capture_file_contents(
            &tree.get_metadata(holder_id).unwrap().relevant_paths,
            &vfs,
        )
        .unwrap();

        let new_tree = rbx_dom_weak::WeakDom::new(
            rbx_dom_weak::InstanceBuilder::new("Folder").with_name("Holder"),
        );
        let staged = syncback_instance(&vfs, &tree, &project, holder_id, new_tree).unwrap();
        staged
            .write_single_file_to_vfs(project.folder_location(), &vfs, &expected)
            .unwrap();

        assert!(vfs
            .metadata("/project/Holder/.gitkeep")
            .with_not_found()
            .unwrap()
            .is_none());
        let reloaded =
            snapshot_from_vfs(&InstanceContext::new(), &vfs, Path::new("/project/Holder"))
                .unwrap()
                .unwrap();
        assert!(reloaded.children.is_empty());
    }

    #[test]
    fn parallel_children_preserve_nested_order_and_sources() {
        let mut imfs = InMemoryFs::new();
        let groups = (0..16).map(|group| {
            let scripts = (0..16).map(|script| {
                (
                    format!("Child{script:02}.luau"),
                    VfsSnapshot::file(format!("return {group} * 16 + {script}")),
                )
            });
            (format!("Group{group:02}"), VfsSnapshot::dir(scripts))
        });
        imfs.load_snapshot("/root", VfsSnapshot::dir(groups))
            .unwrap();
        let vfs = Vfs::new(imfs);
        vfs.set_watch_enabled(false);
        let load = |workers| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap()
                .install(|| {
                    snapshot_from_vfs(&InstanceContext::default(), &vfs, Path::new("/root"))
                        .unwrap()
                        .unwrap()
                })
        };
        let serial = load(1);
        for workers in [2, 4] {
            let parallel = load(workers);
            assert_eq!(
                serde_json::to_value(&serial).unwrap(),
                serde_json::to_value(&parallel).unwrap()
            );
            for (group, child) in parallel.children.iter().enumerate() {
                assert_eq!(child.name, format!("Group{group:02}"));
                for (script, child) in child.children.iter().enumerate() {
                    assert_eq!(child.name, format!("Child{script:02}"));
                    assert_eq!(
                        child.properties[&rbx_dom_weak::ustr("Source")],
                        rbx_dom_weak::types::Variant::String(format!(
                            "return {group} * 16 + {script}"
                        ))
                    );
                }
            }
        }
    }

    #[test]
    fn numbered_exports_reload_in_order_with_legacy_and_mixed_layouts() {
        for (marker, name, extension) in [".__", "~"].into_iter().flat_map(|marker| {
            ["bucket", "Part.__2", "Part__10", "Odd?.__10"]
                .into_iter()
                .flat_map(move |name| {
                    ["json", "jsonc"]
                        .into_iter()
                        .map(move |extension| (marker, name, extension))
                })
        }) {
            let base = sanitize_stem(name, "ModuleScript");
            let mut entries = Vec::new();
            for number in 1..=14 {
                let stem = if number == 1 {
                    base.clone()
                } else {
                    format!("{base}{marker}{number}")
                };
                let source = VfsSnapshot::file(format!("return {number}"));
                let meta = VfsSnapshot::file(format!(r#"{{"name":"{name}"}}"#));
                if number % 2 == 0 {
                    entries.push((
                        stem,
                        VfsSnapshot::dir([
                            ("init.luau".to_owned(), source),
                            (format!("init.meta.{extension}"), meta),
                        ]),
                    ));
                } else {
                    entries.push((format!("{stem}.luau"), source));
                    entries.push((format!("{stem}.meta.{extension}"), meta));
                }
            }
            let mut imfs = InMemoryFs::new();
            imfs.load_snapshot("/root", VfsSnapshot::dir(entries))
                .unwrap();
            let vfs = Vfs::new(imfs);
            vfs.set_watch_enabled(false);
            for workers in [1, 4] {
                let loaded = rayon::ThreadPoolBuilder::new()
                    .num_threads(workers)
                    .build()
                    .unwrap()
                    .install(|| {
                        snapshot_from_vfs(&InstanceContext::default(), &vfs, Path::new("/root"))
                            .unwrap()
                            .unwrap()
                    });
                assert_eq!(loaded.children.len(), 14);
                for (index, child) in loaded.children.iter().enumerate() {
                    assert_eq!(child.name, name);
                    assert_eq!(child.class_name, ustr("ModuleScript"));
                    assert_eq!(
                        child.properties[&ustr("Source")],
                        Variant::String(format!("return {}", index + 1))
                    );
                }
            }
        }
    }

    #[test]
    fn parallel_children_report_first_ordered_error() {
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot(
            "/root",
            VfsSnapshot::dir((0..16).map(|index| {
                (
                    format!("Child{index:02}.model.json"),
                    VfsSnapshot::file("not json"),
                )
            })),
        )
        .unwrap();
        let vfs = Vfs::new(imfs);
        for workers in [1, 2, 4] {
            let error = rayon::ThreadPoolBuilder::new()
                .num_threads(workers)
                .build()
                .unwrap()
                .install(|| {
                    snapshot_from_vfs(&InstanceContext::default(), &vfs, Path::new("/root"))
                })
                .unwrap_err();
            assert!(
                format!("{error:#}").contains("Child00.model.json"),
                "{error:#}"
            );
        }
    }

    #[test]
    fn empty_folder() {
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot("/foo", VfsSnapshot::empty_dir())
            .unwrap();

        let vfs = Vfs::new(imfs);

        let instance_snapshot = snapshot_dir(
            &InstanceContext::default(),
            &vfs,
            Path::new("/foo"),
            "foo",
            None,
        )
        .unwrap()
        .unwrap();

        insta::assert_yaml_snapshot!(instance_snapshot);
    }

    #[test]
    fn folder_in_folder() {
        let mut imfs = InMemoryFs::new();
        imfs.load_snapshot(
            "/foo",
            VfsSnapshot::dir([("Child", VfsSnapshot::empty_dir())]),
        )
        .unwrap();

        let vfs = Vfs::new(imfs);

        let instance_snapshot = snapshot_dir(
            &InstanceContext::default(),
            &vfs,
            Path::new("/foo"),
            "foo",
            None,
        )
        .unwrap()
        .unwrap();

        insta::assert_yaml_snapshot!(instance_snapshot);
    }
}
