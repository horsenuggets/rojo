# Rojo Changelog

<!-- DIRECTIONS
Thanks for contributing to Rojo! Please add your change to the "Unreleased" section below.

Use the following format:

```
## Unreleased

* Made a change to Rojo ([#0000])

[#0000]:  https://github.com/rojo-rbx/rojo/pull/0000
```

When adding your link definition, please keep them in ascending order (lowest number first).

Making a new release? Simply add the new header with the version and date underneath "Unreleased" and add the version link, like so:

```
## Unreleased

## [0.0.0] (January 1st, 1970)

* ... the changes here

[0.0.0]: https://github.com/rojo-rbx/rojo/releases/tag/v0.0.0
[#0000]: ... the other links go after the release link
```
-->

## Unreleased

* Made the first connect of a live edit place much faster on large projects. The place
  is exported from the tree the server holds, so the plugin now reads only instance
  names, classes and children to map it, instead of downloading and diffing every
  property. The place records the message cursor it was exported at, and the plugin
  clears it on load. A reconnect, a reloaded plugin, a reopened place, a filesystem
  change made before connecting, or any Studio edit made before the session observes
  the place all fall back to the full read and diff. Projects that set properties on
  the DataModel root, and protected forward sync sessions, always use the full diff.

## `7.7.1-horse.2.29`

* Kept Studio edits made while a two-way session is still connecting. On a large place
  the initial sync could take long enough for an edit to slip in first, and its catch-up
  then undid it: moved or renamed instances were replaced by fresh copies, pasted ones
  were deleted, and edited properties were put back. These edits now sync once the
  session connects. Recording starts only after a two-way direction is negotiated and
  never during playtests, so protected sessions don't scan excluded content and
  simulation changes are never written back.
* Fixed nested `.luaurc` files hiding aliases declared further up. Like Luau, Rojo now
  layers every ancestor configuration, with nearer files overriding aliases of the same
  name, and resolves each relative target from the file that declares it. Scripts in
  Wally packages, which ship their own `.luaurc`, no longer warn about aliases such as
  `@lune` defined at the project root.

## `7.7.1-horse.2.28`

* Fixed two-way sync rejecting Studio attribute edits on project-defined nodes such as
  Workspace. Attribute changes now persist to the declaring project's `$attributes`
  without changing mounted children or unrelated declarations. Project attribute writes
  respect `ignoreTrees` exclusions for the edited instance and its ancestors.
* Prevented incoming part CFrame updates from dragging connected anchored roots and
  producing unintended syncback transforms. Detached parts retain their existing setter.
* Fixed misleading nil-reference warnings during scoped syncback when existing portable
  target markers preserve references outside the temporary tree. Genuinely unresolved
  references still warn, and explicit reference clears still remove stale markers.

## `7.7.1-horse.2.27`

* Fixed binary model syncback crashes caused by Decal and Texture color map migrations.
  The CLI and plugin now share corrected native texture aliases without dropping
  authored content. Canonical values take precedence over aliases and legacy migrations
  regardless of input order, including deferred XML references and explicit nulls.
* Invalid binary migration targets now return descriptive serialization errors instead
  of panicking.

## `7.7.1-horse.2.26`

* Preserved missing binary properties without inventing unavailable concrete defaults.
  Instances with different property-presence patterns use separate native type groups,
  retaining authored values, references, aliases and migration targets. Fixed place and
  fixture builds with mixed Folder tags and MaterialVariant texture-pack Content.
* Added an offline property-header inventory for explicitly selected public binary model
  files. Reports original native class, property and type metadata without decoding values
  or traversing hierarchy, and refuses service-bearing or whole-place inputs.

## `7.7.1-horse.2.25`

* Drained queued filesystem publications in one ordered worker instead of an unbounded
  Promise chain, preventing C stack overflows when a pending patch releases a large
  backlog or fails during reconciliation. Preserved publication cursors and stopped
  queued work after disconnects.
* Kept Studio deletions from being restored solely because unrelated server updates
  arrived while the deletion batch was pending. Changes to the deleted subtree or its
  ancestry, unknown baselines, and competing filesystem writes remain protected,
  including descendants removed or moved out before the pending deletion is saved.
* Preserved filesystem conflict evidence across repeated directory deletions and recorded
  the previous parents of shared-file Studio moves and removals. Missing deletion targets
  return an error instead of terminating the change processor.
* Saved multiple deletions within one inline metadata file without treating earlier
  deletions in the same batch as competing filesystem changes. Preserved references to
  kept instances and cleared stale reference markers for deleted targets before saving.

## `7.7.1-horse.2.24`

* Used verified concrete defaults for mixed ModuleScript and MaterialVariant property
  columns without replacing authored values or borrowing unavailable defaults. The CLI
  and plugin share the same maintained DOM revision and freshly captured database.
* Kept null object-backed Content distinct from genuine None during binary decoding.
  Empty material Content defaults require original property evidence, matching native
  values, and unchanged post-byte guards; unsupported and unproved values remain withheld.

## `7.7.1-horse.2.23`

* Added exact direct-child preservation boundaries for explicit filesystem-to-Studio
  sessions, with mandatory initial confirmation and protocol negotiation that rejects
  incompatible clients. Protected sessions refuse overlapping filesystem content and
  attached exports instead of treating capture exclusions as forward-sync protection.
  A rejected intermediate filesystem revision invalidates its session even after repair,
  preventing lagging subscribers from receiving its queued transitions.
* Preserved authored native property values without inferring unavailable defaults,
  including mixed particle-emitter schemas, explicit empty attribute maps, and marker-backed
  external references. Unsupported property resets fail visibly rather than disappearing
  from successful acknowledgements. The plugin and CLI use the same pinned maintained DOM
  source, with per-access guards for custom properties and no instance reads when reporting
  unsupported property access.
* Refused hierarchy changes during cooperative removal cleanup, normalized repeated
  protected child exclusions, and skipped obsolete updates after deletion without hiding
  unsupported resets on surviving instances.
* Removed Folder and ObjectValue transport carriers from native fallback serialization.
  ID-keyed buffers preserve authored columns, required parents, and restored references;
  genuinely incomplete columns still refuse. Updated ordinary, directional, and protected
  protocols to reject peers using the previous serialization response.

## `7.7.1-horse.2.22`

* Preserved Studio redo after synced undo by avoiding empty history recordings for
  metadata and unchanged acknowledgements, including NaN values, reordered tags, and skipped
  properties, without skipping Source-context updates or replacement history.
* Batched sibling script additions during large filesystem copies and checked for empty
  `.gitkeep` markers before enumerating directories, preserving alias refreshes and markers
  that are still needed.
* Rearmed direct filesystem watches after atomic replacements and moved-subtree watches
  after renames so subsequent edits remain observable without incidental parent scans.
* Extended the live latency runner with filesystem-patch and instance-creation undo/redo
  checks, and rejected destination checks that finish after their observation deadline.

## `7.7.1-horse.2.21`

* Coalesced filesystem subtree deletion notifications into their containing directory
  refresh instead of publishing each child removal separately, preserving dependency
  refreshes and project-root handling.
* Kept live latency benchmark registrations private and verified every duplicated script's
  contents before reporting Studio-to-filesystem convergence.

## `7.7.1-horse.2.20`

* Preserved outgoing references to unchanged objects when binary fallback replaces an
  instance, alongside incoming references to the replacement.
* Isolated synthetic retired-source limit tests from native filesystem notifications,
  preserving real-disk checkpoints and publication assertions.

## `7.7.1-horse.2.19`

* Allowed live Studio moves and renames beside same-named siblings, allocating numbered
  filesystem paths such as `Model.__2` while preserving Roblox names, contents, and
  identities. Name metadata is committed with the move and recovered after interruptions.
* Removed script metadata sidecars when their last override is the RunContext already
  declared by the script suffix. Full syncback also cleans up redundant context overrides
  on unchanged scripts, while preserving other metadata and directory child order.
* Preserved unchanged metadata Source overrides and original script bytes during cleanup,
  including lowered imports, CRLF line endings, and ignored Source properties.

## `7.7.1-horse.2.18`

* Preserved moved instance identities when a held directory creation event snapshots the
  destination before its rename arrives, using unique native ownership in the served tree.
* Destroyed allocated Studio addition clones when pruning fails, retaining warnings and
  leaving their originals untracked.
* Reconnected legacy marked live-edit places when the same project returns with a new
  server session. Recovery retries are bounded and cancellable, and divergent drafts
  require confirmation. Session-bound directional places retain their recovery safeguards.
* Added repeatable `rojo syncback --from-studio --exclude-studio-child SERVICE/CHILD`
  capture exclusions. Names match case-sensitively at exactly one mapped service's direct
  child boundary, including every same-named sibling. The plugin checks only the child's
  name before excluding its entire subtree from inspection and the single native capture.
  Capture requires a matching updated plugin; ordinary serve protocols are unchanged.
  Excluded independently stored filesystem children are preserved, not deleted. Partial
  model files, inline metadata, project-declared excluded children, colliding outputs, and
  unsafe parent layout changes refuse before writes instead of reconstructing uncaptured
  contents. Existing `ignoreTrees` rules remain post-upload filters, not capture privacy
  controls. File-input syncback is unchanged.

## `7.7.1-horse.2.17`

* Skipped the generated `ExplicitAutoJoints` document metadata that Studio adds to nearly
  every upload, instead of refusing the upload. It is never stored in project or meta
  files. Any other document metadata in an upload still refuses.
* Bound syncback writes to the initial managed filesystem observations, refusing
  concurrent edits. Removing or replacing a folder that holds files Rojo never reads, such
  as `.DS_Store`, now refuses and names those files instead of deleting them. Write paths
  that leave the project folder, contain `.` or `..` components, or pass through a linked
  folder refuse while planning, before the confirmation prompt.
* Identified refused Studio-upload chunks by escaped tag, exact tag bytes, chunk index,
  and decoded length without disclosing payloads or weakening preservation checks.
* Added `rojo syncback --plan <FILE>`, which runs the same planning and refusal checks as
  a real syncback and writes a deterministic JSON plan of added, removed and replaced
  paths and byte lengths to a file outside the project without writing anything else. It
  refuses pending `.rojo` recovery state instead of recovering.
* Prevented plan output from replacing the local input or initially read external project
  files, including path aliases, while allowing distinct hard-link output entries. Restored
  plan-versus-write coverage for the successful old-middleware fixture.
* Made relocation, filesystem observation and persistence refusals name the check that
  failed, such as changed bytes, added or missing children, wrong kinds, leftover journal
  entries, contradicting markers or missing evidence. Reasons summarize only entry kinds,
  byte lengths, counts and child names, never contents or hashes, and refusals still occur
  in exactly the same cases.

## `7.7.1-horse.2.16`

* Refused inline-child materialization into ignored paths or trees before rewriting its
  only persisted metadata owner, including ordinary directory layout transitions.
* Preserved Terrain `AssetContentMap` entries and signed bundle IDs through native and
  tagged JSON exports, equality checks, and persistence hashes. XML exports reject bundle
  references that XML cannot represent. Studio upload decoding rejects unsupported or
  noncanonical map data instead of silently omitting serialized values. Direct dependency
  pins retain the coherent DOM revision when another workspace consumes `librojo`.
* Kept large `Int64` values in explicit tagged form and rejected ambiguous numbers outside
  the exact integer range instead of accepting an already rounded value.
* Preserved native finite numeric values in JSON exports, including tiny offsets and
  near-integer components, and omitted defaults only when they are exactly equal.
  Persistence hashes and write acknowledgements retain those values across repeated writes,
  including updates to existing binary and XML model files.
* Preserved captured script GUIDs, unknown-default empty values, typed unset Content,
  and explicit null references without letting stale target attributes restore them.
  Script Sources remain editable files, and marker-only reference updates still resolve.
  Explicit clears also cancel earlier target rewrites queued in the same patch batch
  without reordering unrelated reference updates. Repeated markers retain only the latest
  target for each property, including targets that return to an earlier value.
  Reference exclusions also protect captured nulls and existing project overrides.
* Added directory `childOrder` metadata using physical filenames and inline child indexes,
  preserving captured sibling order through export and rebuild, including mounted roots.
  Missing sources stay removed and newly added files append without taking another child's
  ordering slot. Materialized inline children keep their authored IDs; model conversions
  that cannot represent nested inline identity refuse instead of silently dropping it.
  Directory-to-model fallbacks retain that provenance and validate the actual carrier.
  Newly added subtrees finalize sibling ordering from actual fallback filenames too.
  Required staged ordering metadata is checked before ignore filtering, including unchanged
  filenames and script/localization initializers, without reading metadata on unchanged paths.
* Preserved graph references when promoting native model roots, and rejected XML model
  UniqueId collisions or invalid types without regenerating captured identities.

## `7.7.1-horse.2.15`

* Fixed newly allocated syncback paths colliding with NTFS short-name aliases by
  sanitizing literal tildes and numbering duplicates with `.__2`, `.__3`, and so on,
  keeping the first unsuffixed.
  Metadata preserves Instance names, and legacy `~N` exports still load in numeric order.
  Full and incremental additions append after existing same-named siblings, including
  sparse legacy ordinals, without treating mixed-case natural numbered names as duplicates.
* Preserved duplicate sibling order and filesystem metadata across legacy exports and
  same-parent layout replacements, including sparse ordinals and metadata-only IDs/schemas
  across directory, binary, XML, and JSON model formats.
* Fixed class and layout replacements deleting their newly written subtree or retaining
  stale script/localization initializers, while retaining ignored-file and conflicting-source
  ownership checks.
* Rewrote existing JSONC script, text, and localization metadata in place so stale name
  and property overrides cannot survive syncback. Ambiguous dual JSON/JSONC sidecars
  are rejected before persistence rather than overwriting either owner.
* Cleaned up tracked model sidecars on removal and preserved reused metadata through
  format conversion. Exact physical ownership protects unrelated case variants, and
  required ignored-sidecar rewrites fail without persisting duplicate identity.

## `7.7.1-horse.2.14`

* Fixed filesystem Source writes being echoed back as Studio edits when several writes
  to one script returned before their change notifications arrived.
* Released the import cache lock before rewriting script Source, so sibling scripts are
  transformed in parallel again.
* The startup refusal for an unfinished rename journal that would write outside its
  project now lists those files and says to keep the journal until they are restored.

## `7.7.1-horse.2.13`

* Added `rojo serve --sync-direction` with `fs-to-studio`, `studio-to-fs`, and
  `bidirectional` modes. Filesystem-only sessions refuse Studio writes. Studio-only
  sessions save Studio edits with Studio authority, keep editor state across reconnects,
  and report when a save replaced a filesystem change. Explicit-direction sessions use a
  new protocol version, so older plugins refuse them instead of syncing incorrectly.
* Studio `RunContext` changes now rename managed script files automatically, keeping the
  instance identity, Source, metadata, children, and `.lua` or `.luau` extension. The
  rename refuses to take over other project mappings and recovers cleanly if a write fails.
* Fixed filesystem Source changes being sent back to the server as Studio edits when
  Studio delivered the change notification after the edit call returned.
* Fixed duplicate-named siblings with equal properties being replaced or duplicated during
  initial sync.
* Fixed unmanaged attribute changes, such as connection markers, triggering filesystem
  writes.
* Fixed accepted default values, such as `Enum.RunContext.Legacy`, being lost in write
  acknowledgements.
* Fixed held Studio deletions consuming newer filesystem changes during their grace period.
* Kept live-edit output locks separate from Studio's place-file locks, so generated places
  can be saved normally.
* Disabled notification sounds by default. The Play Sounds setting and saved preferences
  are unchanged.

## `7.7.1-horse.2.12`

* Fixed runtime alias imports for projects with filesystem mounts outside their project
  directory, including relocated private build projects. Build and live-update resolution
  now retain external mounts and reject unmapped DataModel alias targets instead of
  emitting filesystem paths as runtime imports. Symlinked package mounts preserve
  extensionless module imports through canonical filesystem targets.

## `7.7.1-horse.2.11`

* Shortened the `rojo serve` start message to two sentences, `Rojo+ server listening on
  localhost:PORT.` and the browser link, with the address and URL muted. The network
  exposure warning is now plain yellow sentences.
* Reworded `rojo build` output as `Building project NAME...` and
  `Built project NAME as FILE.`, with the project name muted and the place or model file in
  bright cyan bold.
* Added `rojo serve --live-edit-place <TEMPLATE>`, which writes the served project to a
  `.rbxl` or `.rbxlx` place once the server is listening, replacing `{port}` in the path
  with the bound port. The place's Workspace carries the `__RojoPlus_LiveEditUrl` marker,
  so the plugin connects as soon as Studio opens it, while the served tree never gets the
  attribute. Old files at the path are removed before the start message, the new file
  appears atomically, and a failed write stops the server with an error. Live edits no
  longer need a separate `rojo build` and marking pass.

## `7.7.1-horse.2.10`

* Stopped queued two-way sync writes from reaching the server after the filesystem replaced
  or removed their instance, which repeated conflict and unknown-instance notifications.
  Each write now drops only operations whose captured target changed before dispatch,
  reports them as superseded, and still sends edits to surviving instances.

## `7.7.1-horse.2.9`

* Allowed safe Studio moves and renames through explicit mappings equivalent to built-in
  mappings, preserving authored imports, metadata, managed identities, and relocation
  safeguards.
* Protected pending script, Parent, and Name edits with captured generations and causal
  write coverage. Older echoes and asynchronous Source completions no longer replace newer
  editor intent, and unrelated filesystem observations retain their own authority.
* Applied Source updates to open documents through minimal UTF-8-safe range replacements,
  preserving selections outside the replacement without forcing the cursor over user input.
* Preserved exact editor drafts in a bounded, project-private recovery store before genuine
  filesystem conflicts replace them. Recovery supports explicit read, restore, and discard,
  survives server restart, and refuses automatic replay onto a different script identity.
  Authorization follows refreshed syncback rules. Unix storage validates owned directories
  and uses descriptor-relative operations rather than following replaced cache paths.
* Preserved the last served root while its source is unavailable instead of panicking on
  root deletion. Restoring the source reconciles subsequent changes without replacing IDs.
* Reduced structural import-refresh work by retaining only Source and relevant metadata
  in temporary refresh snapshots, without weakening transactional mapping validation or
  changing native model payloads. Mapping normalization computes path depths once while
  preserving stable alias priority and duplicate-mount validation.
* Reused successful require-call syntax extraction for exact unchanged source within a
  bounded process-local cache. Alias files, package ownership, and mappings are still
  resolved afresh, and invalid source retains the same parse failures.
* Kept sourcemap watchers safe when queued additions have already been removed, and
  refreshed script-only maps when class changes remove the last matching script.
* Read new entries in directory-backed project mounts independently, avoiding repeated
  subtree snapshots for queued paths that have already disappeared. Optional aliases,
  referenced projects, shared views, and dependent ancestors retain full reconciliation.
* Avoided redundant ordinary-file canonicalization for verified missing entries while
  retaining full dependency checks for project rules, uncertain paths, and unresolved
  symlinks. Directory removals also reconcile declared aliases through chained symlinks.
* Kept Source baseline history proportional to changed scripts rather than passive project
  size. Genuine history pressure fails closed and establishes a fresh read revision without
  depending on unrelated filesystem activity.
* Preserved Source interpretation across transform-only normalizations and storage relayouts,
  retaining own-write versus filesystem provenance and existing unsupported-layout guards.
* Avoided repeatedly comparing derived project-wide import mappings when recording local
  recovery structure. Ownership, storage layout, namespace, and write-policy changes retain
  their retirement validation.

Verification boundaries remain explicit. Sustained large-project watcher usage measured
roughly 53% of one CPU core, so the below-50% target is not met. Native keyboard undo/redo
was not exercised, and controlled restart recovery does not establish power-loss durability.
The newly reported metadata-and-folder deletion notification loop is a separate follow-up.

## `7.7.1-horse.2.8`

* Preserved filesystem authority for every affected sibling write when an earlier write
  in the same batch discovers a structural change in their shared model. Ordinary
  property edits still favor Studio when their ancestry has not changed.

## `7.7.1-horse.2.7`

* Avoided full-project copies and import-mapping rebuilds for unchanged filesystem events
  and ordinary property or script edits. Structural changes still validate atomically,
  and bidirectional synchronization retains filesystem-authoritative conflict handling.
* Fixed Studio writeback for text values and localization CSV contents, including empty
  text, while preserving unrelated adjacent metadata and filesystem-authoritative conflicts.
* Indexed import-path mappings once per refresh instead of scanning every mount for each
  import, preserving mapping precedence and script aliases during structural edits.
* Restored authored aliases when edited scripts contain generated relative imports.
  Alias-save bookkeeping no longer triggers false structural conflicts for pending edits.
* Let ordinary Studio property edits, including interactive scaling and movement, merge
  onto current disk values without false conflicts from earlier writes in the same drag.
  Unrelated disk properties remain intact, while structural and file-payload conflicts
  retain filesystem authority. Delayed server echoes no longer overwrite newer local
  property edits while their batches are pending or in flight, and genuine filesystem
  conflicts still restore the server value after their announcements arrive. Property
  values are encoded once per batch rather than on each change signal, and omitted
  encodings release their pending guards. Structural revisions are indexed per instance so repeated writes with
  an older cursor do not repeatedly scan intervening ordinary-property announcements.
  Property aliases share canonical guards and batch encodings. Server snapshots and
  persisted edits use canonical names without conflicting legacy keys, including default
  resets. Explicit canonical keys win within an authored map, and later metadata overlays
  retain precedence. Alias-spelled syncback exclusions still apply to canonical writes.
* Required protocol version 12 and validated publication cursors and nested patch fields
  in every write response. Acknowledgements cannot predate progress known at dispatch,
  but subscription progress can advance while a response is in flight. Older peers are
  rejected before syncing. Unreadable, incomplete, or unprocessed acknowledgements stop
  the session and queued writes without replaying older values or leaving a disconnected
  context tracking Studio edits. Property guards release only after result processing
  and callbacks succeed.
* Distinguished filesystem-origin payload changes from earlier Studio saves, allowing
  successive script, text, and localization edits to share a captured cursor without
  conflicting with themselves. Requested fields and structural ancestry retain indexed
  conflict checks, immediate disk validation, and expected-byte protections.
* Guarded asynchronous Source application with editor text and observed edit revisions,
  preserving newer drafts even when typing returns to the original text. Superseded
  callbacks cancel safely, overlapping remote writes converge, and pending observers
  disconnect on completion, errors, or destruction without serializing initial sync.
* Preserved unsaved transformed-script drafts when strict import inversion refuses
  incomplete or ambiguous edits. Typed serialization errors remain failures, not saves,
  and do not publish synthetic Source restorations. Exact write-completion cursors and
  buffered-message cursors keep later genuine filesystem edits authoritative.
* Reconciled existing project property overrides for model-backed and nested-project paths,
  including alias cleanup and default resets, without duplicating model-owned fields.
  Compact instance metadata now round-trips omitted empty rule lists and directory
  middleware while file sync rules still reject directory-only middleware.
* Normalized existing authored filesystem mounts before snapshotting, keeping property
  write targets aligned with atomic validation across parent components and path aliases.
* Kept recursive filesystem watching active when atomic saves remove unregistered temporary
  paths, avoiding native watcher restarts that could lose concurrent external edits.
* Corrected numeric UI binding interpolation and the development plugin's TestEZ lookup,
  and resolved production Luau analysis diagnostics without changing decoder behavior.
* Added fine-grained profiling scopes for filesystem refreshes, import mapping validation,
  Studio writeback, and sourcemap generation using the existing Tracy profiling feature.
  Studio timing labels now appear in MicroProfiler independently of console timing logs,
  with coroutine-local nesting and balanced scopes when patch application fails.
  Yield-capable operations use wall-time spans rather than invalid CPU annotations.
  Opt-in write diagnostics correlate request identities, cursors, queue depth, patch
  counts, byte sizes, and wall timings without formatting script payloads.

* Matched automated release tags to the exact unprefixed version and built commit while
  rejecting duplicate versions under either current or historical tag spelling.

## `7.7.1-horse.2.6`

* Preserved readable `Workspace.ExplorerIconContent`, `Workspace.ReplicationFrequency`,
  and `Workspace.ReplicationThroughput` in whole-place exports despite older reflection
  metadata. Captures read current values and retain explicit warnings for unreadable or
  unsupported values without inventing defaults.

## `7.7.1-horse.2.5`

* Added opt-in `rojo serve --shutdown-on-stdin-eof` to stop launcher-owned servers when
  standard input closes, without waiting for active HTTP or WebSocket clients.

## `7.7.1-horse.2.4`

* Preserved native binary capture chunks instead of decoding and rewriting their property
  values. Binary exports retain opaque Terrain data, metadata, identities, and references;
  model exports keep Studio's original bytes. Place exports add service containers without
  changing existing identifiers or shared-string indexes. XML conversion rejects data it
  cannot preserve instead of silently dropping it.
* Captured readable read-only service properties, complete backup attributes, and additional
  native-persisted service containers. Preserved null service references and references to
  captured roots or services, including `Workspace.CurrentCamera`, using explicit capture
  identities. The server and plugin now require protocol version 11. Reconstructed collision
  group data through public PhysicsService APIs while preserving actual group IDs and
  masks, and captured authored base-material overrides through the public MaterialService
  getter. Encoded readable security capabilities as exact unsigned 64-bit integers without
  duplicating deprecated enum aliases. Normal filesystem syncback retains its existing
  attribute ownership rules.
* Included readable `Workspace.NextGenerationPhysicsSolver` and
  `Lighting.LightAttenuationMode` despite older reflection metadata, preserving their current
  enum values without translating deprecated settings.
* Distinguished unreadable service fields from unsupported encodings in export warnings.
  Whole-place exports still require `--allow-incomplete`; protected service state is not
  inferred, bypassed, or presented as equivalent to native Studio Save As. Explicitly warned
  that unavailable `Workspace.NeedsPivotMigration` can cause Studio to clear legacy
  non-descendant `PrimaryPart` references when reopening a draft, even when those references
  are correctly preserved in the exported binary.

## `7.7.1-horse.2.3`

* Included AvatarSettings, HttpService, and TestService in whole-place exports. They are
  persisted place services with the Service tag, but were absent from the container
  allowlist, so their children and properties were silently omitted.

## `7.7.1-horse.2.2`

* Fixed whole-place exports failing with a capture-root mismatch when runtime players are
  present. Player instances are excluded with a warning, matching Studio serialization,
  while persistent children and properties of the Players service remain captured.

## `7.7.1-horse.2.1`

* Added a draft `rojo export` command that captures live Studio content through an existing
  serve port, including unsynced instance subtrees, and writes binary or XML model and
  place files. Models accept exact slash-separated `--instance` paths or `--selection`.
  Terrain voxel data, material colors, water settings, and children are included in both
  binary and XML captures. Whole-place captures require `--allow-incomplete` because some
  service data is not preserved like native Studio saves. Export does not write back to
  project files or require two-way sync. The server and plugin must both use protocol
  version 10.
* Syncback now stores automatically laid-out Terrain as a binary `.rbxm` subtree, even
  with `instancesAsDirectories` enabled, preserving voxel data and Terrain children.
  Existing Terrain directories migrate on syncback, while explicit project sources and
  ignore rules remain authoritative. Writing a Terrain binary model adds a path-specific
  Git LFS rule to the consuming project's applicable `.gitattributes`, preserving existing
  content, accounting for later and nested overrides, and refusing stale or excluded
  attributes writes. Dry runs do not modify attributes.
  Consuming clones and CI still need Git LFS installed and configured normally. Continuous
  voxel-edit capture is separate from this filesystem representation.

## `7.7.1-horse.2.0`

* Added source-authoritative Wally package mounts using validated install provenance.
  Local package edits sync to declared sources, while registry and generated differences
  warn without writes. DataModel aliases use clone-safe native imports and round-trip
  without rewriting authored aliases.
* Preserved authoritative source paths in sourcemaps and expanded referenced project
  mappings for package-aware import resolution.
* Refreshed import mappings and authored-source transformations before publishing project
  remounts or structural watcher changes, without changing unrelated references. Remounts
  and their final imports form one undoable patch, while ordinary script saves stay shallow.
* Preserved effective source overrides and working imports on resolution failure. Rejected
  remounts keep the previous project rules, layout, and revision intact.
* Guarded package replacements, moves, promotions, and relayout recovery with exact
  ownership evidence, source-generation checks, and canonical ancestor validation.
* Kept live properties and ownership metadata intact while serializing package batches,
  and reported whole-tree source conflicts as unsaved writes rather than empty success.
* Reported excluded or unpersisted package properties individually without acknowledging
  unsaved edits, while saving the allowed properties in the same batch. Canonical saved
  values are acknowledged and corrected in Studio after refreshing project-owned nodes.
* Preserved selected original project files and directory entrypoints during package
  syncback, preventing transparent nested projects from revisiting their outer project.
* Resolved local package dependency aliases through each installed package's own shims,
  preserving other original-source aliases and reversing imports during syncback.
* Associated installed cache events with existing original-source instances, retaining
  redirected package-root watches and preventing duplicate mounts or false revisions.
* Published DOM mutations and their read cursors as one revision, preserving strict stale
  write checks without exposing an updated tree with an older cursor.
* Normalized provenance and test comparison keys across Windows, Linux, and macOS.
* Added interruption, ownership-change, source-conflict, and package round-trip coverage.

## `7.7.1-horse.1.8`

* Changing `syncbackRules.modelTrees` or `instancesAsDirectories` while serving now moves
  matching instances between model files and directories right away when Studio is
  authoritative, keeping their IDs so Studio sees no change. Instances stored in a
  folder's metadata move out with their outermost ancestor there. A relayout that would
  rewrite a file `ignorePaths` excludes is refused, and one that would lose an instance
  is undone, until a later rule change lets it through. Files another instance also
  comes from are never moved. An interrupted relayout is undone the next time the server
  starts, from a manifest it writes before moving anything. Under Filesystem authority,
  layouts on disk never change. Before any write says which side wins, the first one
  decides. Other project file changes, like `ignoreProperties`, now apply to two-way sync
  writes without restarting the server.
* Something new in a folder on disk is now read on its own instead of with the folder's
  whole subtree, which took over half a second in a folder of about 4,500 files and now
  takes about 0.1 milliseconds. Editor swap files and `.DS_Store` no longer trigger a
  full read either.
* A syncback `.gitkeep` is now removed once its folder gets other contents, from Studio
  or from disk, and a folder that a deletion from Studio leaves empty gets one back. A
  `.gitkeep` with contents is never touched.

## `7.7.1-horse.1.7`

* Two-way sync now saves instances created in Studio. A new subtree is written as the
  files a syncback would write for it, keeping the IDs Studio gave it, so the server's
  announcement of it never creates a second copy. This needs protocol version 9, so the
  server and plugin must be updated together.
* Two-way sync now saves edits, moves, and deletions of instances that share a file with
  others, like children stored in a directory's `init.meta.json` and everything inside a
  `.rbxm`, `.rbxmx`, or `.model.json` file. Instances created under or moved into a
  script promote it to a directory. Moves between files keep instance IDs, and references
  between instances in JSON files are linked through `Rojo_Id` and `Rojo_Target_*`
  attributes. A reference to an instance in another file is linked through that
  instance's `Rojo_Id`, including references set on new instances and on children in a
  directory's metadata, and one whose target has no ID is reported instead of being
  dropped silently. Shared-file writes follow the same Filesystem and Studio authority
  rules as other writes, check the files they rewrite against what was read, honor
  `ignoreProperties`, and keep a model root's metadata ID.
* Studio sends its writes in order and keeps a batch's starting point while new
  instances are serialized, so a later edit never reaches the server first or overwrites
  a change it didn't see.
* Fixed moving an instance to the root of a place project, deleting a folder's last
  attribute, and creatable instances at the DataModel root being treated as services.
* Fixed the macOS watcher missing deletions and case-only renames, which could leave a
  moved folder in both places.
* Fixed deleting a parent and its descendant in one batch, which could crash the server,
  and deleting a folder that syncback had kept with a `.gitkeep`. Deleting a file now
  also deletes its adjacent `.meta.json` or `.meta.jsonc`, and a new file never takes the
  name of an existing one.
* Fixed undoing a saved deletion in Studio, which now saves the instances again.
* Fixed Studio replacing an instance when its server metadata changed, which broke
  references to it.
* Fixed rereading a model file reporting its references and pivots as changes, which made
  Studio rebuild the whole model after each edit.
* Syncback no longer writes unset `Content` properties like `ExplorerIconContent`.

## `7.7.1-horse.1.6`

* Yield while hydrating and diffing during the initial sync, so connecting to a large
  place no longer runs past Studio's script timeout. Studio stops a timed-out script
  without an error the plugin can catch, which left the session stuck on "Connecting"
  with nothing reported. A place with about 340,000 instances used to block Studio for
  18 seconds in one stretch while connecting, and now stays responsive. Disconnecting
  partway through stops the sync where it is. Studio can now be edited while it
  connects, so two-way sync holds those edits until the whole place is known instead of
  judging them against half of it. An edit made before the sync has compared that
  instance still counts as a difference, and accepting the sync replaces it with the
  filesystem's value.
* Fixed a live edit place falling back to the user's sync settings when its session
  address and its `__RojoPlus_LiveEditUrl` marker differ only by an `http://` prefix.
* Added `syncbackRules.modelTrees`, a list of rules that store whole subtrees in a single
  model file. Each rule has a `pattern` glob that is matched against the path of an
  Instance in the DataModel (like `Workspace/Maps/*/Effects`) and an optional `format` of
  `rbxm` (the default) or `rbxmx`. A matching Instance is written with all of its
  descendants to one file, even when `instancesAsDirectories` is set, which keeps deep
  hierarchies from producing paths that are too long for Windows. Adding a rule or
  changing its format moves the matching Instances to their new layout on the next
  syncback, whether or not they changed in the place. With `instancesAsDirectories`, a
  model file that no rule matches anymore goes back to directories the same way. Without
  it, syncback keeps the format each Instance already has on disk, as it always has.
  Instances defined by a project file, including the roots of nested project files, keep
  their layout while rules still apply below them. Syncback stops with an error when a
  rule would remove a path that `ignorePaths` excludes, including files Rojo doesn't read,
  or absorb a subtree that `ignoreTrees` excludes.
* Model files now read an adjacent `.meta.json` or `.meta.jsonc` file, and syncback uses
  it to keep the real name of a model's root when the file system can't hold it. Syncback
  removes `properties` and `attributes` from that file, since the model file stores them,
  and leaves its other fields as they are.

## `7.7.1-horse.1.5`

* Connect the Rojo+ plugin automatically when a place carries a
  `__RojoPlus_LiveEditUrl` attribute on `Workspace`, formatted as `host:port`. A live
  edit place then connects, accepts its initial sync, and turns on two-way sync with
  `Filesystem` authority for that session, without changing any setting. The initial
  patch is accepted without confirmation because the place was built from the tree the
  server sends, and a live edit marker takes priority over auto-reconnect.
* Pin two-way sync authority per session, so a live edit place keeps resolving conflicts
  in favor of the filesystem even when the user's setting says `Studio`.
* Leave `__RojoPlus_*` attributes in Studio when diffing and applying, since a build
  bakes them into a place and the filesystem never holds them. This also stops
  `__RojoPlus_ConnectionUrl` from being written to disk by two-way sync.

## `7.7.1-horse.1.4`

* Fixed the Rojo+ Studio plugin loading without running. Its entry script now builds with
  the Plugin `RunContext` instead of Server, which Studio never runs for local plugins.

## `7.7.1-horse.1.3`

* Added a `--path` flag to `rojo plugin install` and `rojo plugin uninstall` that targets
  a custom plugins folder instead of Roblox Studio's default. The folder must already
  exist, so a mistyped path fails instead of installing the plugin where Studio never
  loads it.
* Choose syncback script suffixes from the instance class and `RunContext`. LocalScripts
  use `.local.luau`, legacy Scripts use `.legacy.luau`, and Scripts with Server or Client
  context use `.server.luau` or `.client.luau`. Recognize `.local` and `.legacy` script
  suffixes without custom sync rules, and interpret the default `.server` and `.client`
  suffixes as explicit RunContexts regardless of `emitLegacyScripts`. Preserve script
  kinds when rebuilding exported files, including scripts with children. Normalize
  unchanged script filenames during full syncback without overwriting unmanaged files.
  Reject scoped two-way edits that require a filename change and direct them to full
  syncback instead of saving a mismatched script kind. Preserve custom-rule stems,
  adjacent metadata, and initializer source extensions during suffix migrations. Reject
  migrations excluded by ignore paths, and retain explicit execution-context overrides
  for fixed project paths while respecting ignored properties. Use effective nested sync
  rules and reject conflicting staged source or metadata destinations before persistence.
  Reject destinations whose sync rules would change the script kind or decoded name, and
  preserve tracked script representations when execution context is ignored. Apply
  destination context to newly added scripts, including new folders inside nested projects.

* Drop an obsolete metadata `id` immediately when a new `Rojo_Id` attribute replaces it,
  so exporting a place does not need a second syncback to remove the stale ID.

## `7.7.1-horse.1.2`

* Persist two-way sync renames and parent changes for filesystem-backed instances as
  recoverable, no-clobber relocations. Directory moves preserve unmanaged contents, file
  moves include existing metadata sidecars, and moved instances keep their IDs and path
  indexes. Validate batch parent graphs before applying moves, respect the selected
  conflict authority, and recover interrupted relocations before loading a serve session.
  Moving a child into a managed file-backed script promotes the parent to a directory
  with its original initializer kind and `.lua` or `.luau` extension. Parent and child
  metadata sidecars and unmanaged child files survive promotion, and empty promoted
  parents stay directories. Promotions stage their output and originals in recoverable
  journals before installation. Project-defined, aliased, custom-mapped, model, and
  inline cross-owner moves are rejected without overwriting destination files. The
  project's reserved `.rojo/` cache cannot be re-included by negated ignore patterns.
* Report the actual listening port when `serve` or Studio syncback uses `--port 0`,
  and use OS-assigned ports in live server tests to avoid socket collisions.
* Write whole floating-point JSON values without `.0`, and round values within
  `0.000001` of an integer (including zero) when writing metadata, projects, and JSON
  models. Two-way sync acknowledges normalized values so repeated edits stay stable.
  Hash rounded zero consistently regardless of sign so negative-zero attributes do not
  trigger repeated syncback rewrites. Compare JSON-backed values after default-value
  normalization and keep unchanged directory metadata files untouched, while preserving
  tiny property changes in binary models.
* Add a UI Labs storybook for the plugin. Serve `storybook.project.json`, connect, and
  open UI Labs to preview the plugin's buttons, inputs, checkboxes, dropdowns, tags,
  header, spinner, and its connecting, error, not connected, and settings pages one at a
  time. Every story has controls for the brand color and transparency, and stories live in
  `plugin/stories/` so they aren't included in the built plugin.
* Add a Two-Way Sync Authority setting that chooses which side wins when a Studio edit
  meets a file change Studio hasn't seen yet. `Filesystem`, the default, keeps today's
  behavior and restores the disk value in Studio. `Studio` writes every value Studio
  edited over the file, while disk changes to values Studio didn't touch are kept and
  sent to Studio. Stale batches and deletions are saved too, deletions still never remove
  files the server doesn't know about, and a file that keeps changing mid-write is retried
  a few times before the edit fails. Set it in the plugin settings or with
  `shared.RojoPlus.setTwoWaySyncAuthority`, and it applies from the next write.
* Keep Studio's version when rejecting the sync confirmation, even if the file changes
  again before the write lands.
* Apply each saved two-way sync edit before the next one in the same batch, so editing a
  child right after renaming its inline parent no longer conflicts with the rename.
* Bump the server and plugin protocol version to 8, since write requests now carry the
  chosen authority and managed parent changes.
* Show the usual protocol version mismatch message when the plugin connects to an older
  server that answers in JSON, like upstream Rojo. It used to fail with "attempt to index
  number with 'protocolVersion'" instead.
* Stop two-way sync from warning "Cannot sync non-nil Parent property changes yet" for
  every instance inside a folder that moved. It fired for each nested instance on the
  initial sync, and for everything inside a folder that was moved or deleted in Studio,
  because a change to an ancestor was treated as a change to each descendant's own parent.

## `7.7.1-horse.1.1`

* Stop syncback from rewriting files when the same place is synced again. Rewriting an
  instance's metadata no longer adds an `id` next to the `Rojo_Id` it was read from, and
  instances that references point at keep the `Rojo_Id` they have on disk instead of
  getting a new one every run. That second case affected every `--from-studio` run, since
  Studio hands out new UniqueIds each time, and place files without UniqueIds.
* Load same-named siblings in the order syncback numbered them when they're written
  differently, like `Twin.luau` and `Twin~2/`. They used to load in reverse, so
  `rojo build` and `rojo serve` swapped them.
* Never give a referenced instance an ID another instance already has, which could
  happen when a referenced instance was renamed and a new one took its old name.
* Keep the `Rojo_Id` of a referenced project root, like the root of a model project,
  instead of making a new one every run.
* Rebrand the fork as Rojo+. The CLI, plugin toolbar, panel title, and messages say Rojo+,
  and the panel header shows "Rojo+" instead of the version. `rojo plugin install` writes
  `Rojo+.rbxm` and the release asset is `Rojo+.rbxm`, so Rojo+ can be installed alongside
  upstream Rojo without either replacing the other.
* Give Rojo+ its own plugin action IDs, sound widget ID, and dock widget ID, so it runs
  next to another Rojo plugin in the same Studio. The panel's dock position no longer
  resets on every update, but keyboard shortcuts bound to the old actions need to be bound
  again.
* Expose the plugin API as `shared.RojoPlus`. It's also published as `shared.Rojo` for
  existing scripts unless another Rojo build already holds that name, and unloading the
  plugin only clears names that still point at Rojo+.
* Write composite values with a NaN or infinite component, like
  `NumberRange.new(0, math.huge)` or a `UISizeConstraint.MaxSize` of `(300, inf)`, in a
  tagged form such as `{"NumberRange": [0.0, "inf"]}` instead of skipping them. Syncback,
  build, serve, and two-way sync keep them for properties and attributes, so they no
  longer reset to a default on rebuild.
* Stop treating infinity as equal to the largest finite float when comparing values, and
  stop two-way sync from restoring the disk value over an identical NaN value.
* Compare NaN and infinite components exactly in the plugin, so a value like
  `Vector3.new(0/0, 0, 0)` no longer shows up as changed on every sync and two different
  NaN vectors are no longer treated as equal.

## `7.7.1-horse.1.0`

* Add `rojo syncback --from-studio`, which syncs back the place open in Studio without
  saving a file first. Run it, then call `shared.Rojo.syncbackFromStudio()` in Studio. The
  plugin serializes every service the project maps in one call, so references between
  services are kept, and uploads it in parallel parts. Instances Studio skips are listed,
  and the current camera is left out like it is for place files. If the place is missing
  something the project maps, nothing is sent, so its files aren't removed.
* Show the server's error details in the plugin instead of the raw response body when a
  request fails.

## `7.7.1-horse.0.16`

* Sort properties and attributes by name when syncback writes metadata and `.model.json`
  files, so syncing the same place into an empty folder writes the same files every time
  instead of shuffling keys in hash map order.

## `7.7.1-horse.0.15`

* Skip empty binary properties the reflection database has no default for, such as the
  `SerializedOverrides` that newer Studio versions write on every instance, so syncback
  doesn't add an empty value to every instance's metadata.
* Stop inline syncback from giving an instance an ID inherited from the old tree when it
  has its own `Rojo_Id` attribute or another instance holds that ID, which happened when
  duplicate-named siblings were reordered and made `rojo build` resolve Ref properties to
  the wrong instance.
* Parse JSON numbers exactly, so unchanged metadata values keep their text instead of
  alternating between two spellings of the same number on every syncback.
* Write `sourcemap.json` files minified again, as upstream Rojo does.
* Bump the server and plugin protocol version to 6, since two-way sync writes now carry
  cursors and return explicit results that older peers don't understand.
* Never replace protected instances, like the current camera or services, through sync
  fallback, and keep their updates reported as unapplied.
* Reject two-way sync writes that would change a file excluded by `ignorePaths`, and
  writes to instances whose metadata is split across `init.meta.json` and
  `init.meta.jsonc`.
* Reject changing the two-way sync setting through `shared.Rojo` while a sync
  confirmation is pending.
* Serialize `className` first in directory metadata, including when other keys are present.
* Disable update notifications, update checks, and sync reminders in the fork's Studio plugin.
* Persist supported two-way-sync properties with filesystem authority on conflicts and
  explicit results for saved, conflicted, unsupported, and failed writes.
* Restore filesystem values for stale Studio batches and pending file-watcher changes.
* Atomically replace single-file two-way-sync updates and reject multi-file updates before
  writing, preserving unrepresented files when Studio removes a directory.
* With `instancesAsDirectories`, syncback writes each script-free subtree into its
  directory's `init.meta.json` under `children`, and switches back to a file per child
  once a script appears in it. Two-way sync edits, renames, and deletions of those
  instances rewrite only that file.
* Stop reporting every instance with a `Rojo_Id` attribute as changed, which made
  two-way sync reject all writes to referenced instances.
* Cut `rojo serve` memory for large projects by sharing sync rules between instances and
  no longer tracking absent `init` file paths for every directory (about 75% less heap on
  a 720,000-instance place).
* Write non-finite numbers (NaN and infinity) in attributes and number properties in a
  tagged form like `{"Float64": "inf"}`, so values such as an `inf` duration survive
  syncback, build, and two-way sync. Composite values with a non-finite component, like a
  `Vector3` with NaN, are still skipped so every JSON metadata writer stays readable.
* Studio's write response is logged by `rojo serve` instead of the Studio output.
* Stop syncing `Rojo_Id` and `Rojo_Target_*` link attributes into Studio. Serve resolves
  them into references, and Studio attribute edits keep the ones on disk.
* Never add or remove services, the current camera, or engine-made instances (classes
  that can't be created, like `TouchInterest`) during sync, and use `GetService` for
  services Studio hasn't created yet.
* Keep attributes the filesystem can't hold (`RBX` attributes and composite values with a
  non-finite component) in Studio when diffing and applying.
* Restore the original order of duplicate-named siblings (`Model`, `Model~2`, ...,
  `Model~10`) so serve matches them to the right Studio instances.
* Don't apply `<folder>/<folder>.meta.json` to an `init` script or `init.csv`, since it
  belongs to a same-named child.
* Rewriting a metadata file through two-way sync keeps its key order and the text of
  unchanged values, and writes changed 32-bit numbers in their shortest form.
* Two-way sync writes and file-watcher updates to an instance's own files read only that
  instance, not its folder's whole subtree, so edits to large folders stay fast.
* Reject edits to project-defined instances, including the DataModel, before reading
  anything, and stop the plugin from sending DataModel changes.
* Sync results keep one record per write that moves from pending to its outcome.
* Add `shared.Rojo.getConfirmationSummary()` to inspect a pending sync confirmation.
* Replace the notification sound, whose asset stopped loading as audio, with one bundled
  with Studio.

## `7.7.1-horse.0.14`

* Added bounded parallel project loading, concurrent non-watching filesystem reads, and
  `rojo build --jobs` to control build workers, including watch-mode reloads.
* Reused directory listings to avoid probing absent initializer files for every instance.
* Detected recursive project dependencies and directory symlink cycles without hiding
  earlier ordered errors.
* Fixed the plugin release check to build the root-level plugin project.

## `7.7.1-horse.0.13`

* Fixed the package version reported by release binaries with `rojo --version`.

[7.7.1-horse.0.13]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.1-horse.0.13

## `7.7.1-horse.0.12`

* Added `syncbackRules.instancesAsDirectories` to capture complete instance hierarchies as four-space, newline-terminated JSON metadata, including duplicate and file-system-safe names.
* Preserved StringValue and LocalizationTable contents, and filtered non-finite values that cannot be represented in JSON.

[7.7.1-horse.0.12]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.1-horse.0.12

## `7.7.1-horse.0.11`

* Merged upstream rojo through 7.7.1, bringing the websocket serve protocol, syncback, `init.plugin` support, Windows verbatim path fixes, `rojo serve` origin validation, and clearer startup errors into the fork.

[7.7.1-horse.0.11]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.1-horse.0.11

## `7.7.0-rc.1-horse.0.11`

* Folders containing `init.legacy.luau` now become a `Script` with the Legacy run context, and folders containing `init.local.luau` become a `LocalScript`. Syncback writes the same file names, and `init` scripts now sync their metadata back to `init.meta.json`.

[7.7.0-rc.1-horse.0.11]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.11

## `7.7.0-rc.1-horse.0.10`

* Rewrite alias requires at the head of a call or index chain, such as `require("@packages/Commandline").Command`, `require("@x"):Method()`, and `require("@x")["Key"]`, replacing only the `require(...)` call and leaving the rest of the chain alone.
* Bump StyLua to 2.6.0 and selene to 0.32.0 so plugin code can use Luau `const`, and use `const` in the fork's `SharedAPI` plugin module.

[7.7.0-rc.1-horse.0.10]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.10

## `7.7.0-rc.1-horse.0.9`

* Match alias names without regard to case, as Luau does, so `require("@DevPackages/x")` resolves through a `devpackages` alias.
* Leave aliases that point into the home folder (such as Lune's `~/.lune/.typedefs/`) unchanged instead of rewriting them into broken `./~/...` paths.

[7.7.0-rc.1-horse.0.9]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.9

## `7.7.0-rc.1-horse.0.8`

* Resolve alias requires in Luau `const` declarations (e.g. `const t = require("@packages/t")`). The require parser moves to full_moon 3, which understands `const`, so these requires no longer ship unresolved.
* Resolve alias requires inside function bodies, callback arguments, table fields, and operator expressions, which were previously skipped. Functions with a parameter named `require` are left alone.

[7.7.0-rc.1-horse.0.8]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.8

## `7.7.0-rc.1-horse.0.6`

* Auto-increment port when default port is already in use. When `rojo serve` starts without an explicit `--port` flag and the default port (34872) is taken, it now automatically tries the next available port instead of crashing. The chosen port is displayed in the startup message.
* Improved error handling in `LiveServer::start()` by replacing panicking `.unwrap()` calls with proper error propagation.

[7.7.0-rc.1-horse.0.6]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.6

## `7.7.0-rc.1-horse.0.5`

* Fix double slash in require paths for same-directory aliases

[7.7.0-rc.1-horse.0.5]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.5

## `7.7.0-rc.1-horse.0.4`

* Added shared.Rojo API for programmatic plugin control

[7.7.0-rc.1-horse.0.4]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.4

## `7.7.0-rc.1-horse.0.3`

* Compute alias require paths relative to the DataModel tree instead of the filesystem. Project tree `$path` mappings are now used to determine the correct relative path, fixing cases where the filesystem has directories (e.g. `Source/`) that don't exist in the DataModel.
* Fix init scripts producing `../` instead of `./` for sibling requires. Init scripts usurp their parent folder, so their "current directory" is the folder's parent.
* Filter out duplicate `init` child from `snapshot_lua_init` output. The init script that usurps a folder no longer appears as both the container and a child.

[7.7.0-rc.1-horse.0.3]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.3

## `7.7.0-rc.1-horse.0.2`

* Added `init.plugin.luau` and `init.plugin.lua` support as init scripts. Plugin scripts in `init.plugin.luau` files now usurp their parent directory, matching the behavior of `init.luau`, `init.server.luau`, and `init.client.luau`. This fixes alias resolution for plugin scripts that use folder-based module organization.

[7.7.0-rc.1-horse.0.2]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.2

## `7.7.0-rc.1-horse.0.1`

* Added .luaurc alias resolution during build and serve. Custom alias requires like `require("@packages/Fusion")` are transformed into relative require-by-string paths like `require("../../Packages/Fusion")`. Uses full_moon AST parsing to find require() calls. Leaves `@self` and non-alias requires untouched.

[7.7.0-rc.1-horse.0.1]: https://github.com/horsenuggets/rojo/releases/tag/v7.7.0-rc.1-horse.0.1

## `7.7.0-rc.1`
* `inf` and `nan` values in properties are now synced ([#1176])
* Fixed a bug caused by having reference properties (such as `ObjectValue.Value`) that point to an Instance not included in syncback. ([#1179])
* Fixed instance replacement fallback failing when too many instances needed to be replaced. ([#1192])
* Added actors and bindable/remote event/function variants to be synced back as JSON files. ([#1199])
* Fixed a bug where MacOS paths weren't being handled correctly. ([#1201])
* Fixed a bug where the notification timeout thread would fail to cancel on unmount ([#1211])
* Added a "Forget" option to the sync reminder notification to avoid being reminded for that place in the future ([#1215])
* Improves relative path calculation for sourcemap generation to avoid issues with Windows UNC paths. ([#1217])

[#1176]: https://github.com/rojo-rbx/rojo/pull/1176
[#1179]: https://github.com/rojo-rbx/rojo/pull/1179
[#1192]: https://github.com/rojo-rbx/rojo/pull/1192
[#1199]: https://github.com/rojo-rbx/rojo/pull/1199
[#1201]: https://github.com/rojo-rbx/rojo/pull/1201
[#1211]: https://github.com/rojo-rbx/rojo/pull/1211
[#1215]: https://github.com/rojo-rbx/rojo/pull/1215
[#1217]: https://github.com/rojo-rbx/rojo/pull/1217

## `7.7.0-rc.1`

* Fixed a bug where passing `--skip-git` to `rojo init` would still create a file named `gitignore.txt` ([#1172])
* A new command `rojo syncback` has been added. It can be used as `rojo syncback [path to project] --input [path to file]`. ([#937])
 	This command takes a Roblox file and pulls Instances out of it and places them in the correct position in the provided project.
    Syncback is primarily controlled by the project file. Any Instances who are either referenced in the project file or a descendant
    of one that is will be placed in an appropriate location.

    In addition, a new field has been added to project files, `syncbackRules` to control how it behaves:

    ```json
    {
        "syncbackRules": {
            "ignoreTrees": [
                "ServerStorage/ImportantSecrets",
            ],
            "ignorePaths": [
                "src/ServerStorage/Secrets/*"
            ],
            "ignoreProperties": {
                "BasePart": ["Color"]
            },
            "syncCurrentCamera": false,
            "syncUnscriptable": true,
        }
    }
    ```

    A brief explanation of each field:

    - `ignoreTrees` is a list of paths in the **roblox file** that should be ignored
    - `ignorePaths` is a list of paths in the **file system** that should be ignored
    - `ignoreProperties` is a list of properties that won't be synced back
    - `syncCurrentCamera` is a toggle for whether to sync back the Workspace's CurrentCamera. Defaults to `false`.
    - `syncUnscriptable` is a toggle for whether to sync back properties that cannot be set by the Roblox Studio plugin. Defaults to `true`.

* Fixed bugs and improved performance & UX for the script diff viewer ([#994])
* Rebuilt the internal communication between the server and plugin to use [websockets](https://devforum.roblox.com/t/websockets-support-in-studio-is-now-available/4021932/1) instead of [long polling](https://en.wikipedia.org/wiki/Push_technology#Long_polling) ([#1142])
* Added support for `.jsonc` files for all JSON-related files (e.g. `.project.jsonc` and `.meta.jsonc`) to accompany JSONC support ([#1159])

[7.7.0-rc.1]: https://github.com/rojo-rbx/rojo/releases/tag/v7.7.0-rc.1
[#937]: https://github.com/rojo-rbx/rojo/pull/937
[#994]: https://github.com/rojo-rbx/rojo/pull/994
[#1142]: https://github.com/rojo-rbx/rojo/pull/1142
[#1159]: https://github.com/rojo-rbx/rojo/pull/1159
[#1172]: https://github.com/rojo-rbx/rojo/pull/1172

## `7.6.1`

* Fixed a bug where the last sync timestamp was not updating correctly in the plugin ([#1132])
* Improved the reliability of sync replacements by adding better error handling and recovery ([#1135])
* Small improvements to stability when syncing massive projects ([#1140])
* Added support for JSON comments and trailing commas in project, meta, and model json files ([#1144])
* Added `sourcemap.json` into the default `.gitignore` files ([#1145])

[7.6.1]: https://github.com/rojo-rbx/rojo/releases/tag/v7.6.1
[#1132]: https://github.com/rojo-rbx/rojo/pull/1132
[#1135]: https://github.com/rojo-rbx/rojo/pull/1135
[#1140]: https://github.com/rojo-rbx/rojo/pull/1140
[#1144]: https://github.com/rojo-rbx/rojo/pull/1144
[#1145]: https://github.com/rojo-rbx/rojo/pull/1145

## `7.6.0`

* Added flag to `rojo init` to skip initializing a git repository ([#1122])
* Added fallback method for when an Instance can't be synced through normal means ([#1030])

    This should make it possible to sync `MeshParts` and `Unions`!

    The fallback involves deleting and recreating Instances. This will break properties that reference them that Rojo does not know about, so be weary.

* Add auto-reconnect and improve UX for sync reminders ([#1096])
* Add support for syncing `yml` and `yaml` files (behaves similar to JSON and TOML) ([#1093])
* Fixed colors of Table diff ([#1084])
* Fixed `sourcemap` command outputting paths with OS-specific path separators ([#1085])
* Fixed nil -> nil properties showing up as failing to sync in plugin's patch visualizer ([#1081])
* Changed the background of the server's in-browser UI to be gray instead of white ([#1080])
* Fixed `Auto Connect Playtest Server` no longer functioning due to Roblox change ([#1066])
* Added an update indicator to the version header when a new version of the plugin is available. ([#1069])
* Added `--absolute` flag to the sourcemap subcommand, which will emit absolute paths instead of relative paths. ([#1092])
* Fixed applying `gameId` and `placeId` before initial sync was accepted ([#1104])

[7.6.0]: https://github.com/rojo-rbx/rojo/releases/tag/v7.6.0
[#1030]: https://github.com/rojo-rbx/rojo/pull/1030
[#1066]: https://github.com/rojo-rbx/rojo/pull/1066
[#1069]: https://github.com/rojo-rbx/rojo/pull/1069
[#1080]: https://github.com/rojo-rbx/rojo/pull/1080
[#1081]: https://github.com/rojo-rbx/rojo/pull/1081
[#1084]: https://github.com/rojo-rbx/rojo/pull/1084
[#1085]: https://github.com/rojo-rbx/rojo/pull/1085
[#1092]: https://github.com/rojo-rbx/rojo/pull/1092
[#1093]: https://github.com/rojo-rbx/rojo/pull/1093
[#1096]: https://github.com/rojo-rbx/rojo/pull/1096
[#1104]: https://github.com/rojo-rbx/rojo/pull/1104
[#1122]: https://github.com/rojo-rbx/rojo/pull/1122

## `7.5.1`

* Fixed output spam related to `Instance.Capabilities` in the plugin

[7.5.1]: https://github.com/rojo-rbx/rojo/releases/tag/v7.5.1

## `7.5.0`

* Fixed an edge case that caused model pivots to not be built correctly in some cases ([#1027])
* Add `blockedPlaceIds` project config field to allow blocking place ids from being live synced ([#1021])
* Adds support for `.plugin.lua(u)` files - this applies the `Plugin` RunContext. ([#1008])
* Added support for Roblox's `Content` type. This replaces the old `Content` type with `ContentId` to reflect Roblox's change.

    If you were previously using the fully-qualified syntax for `Content` you will need to switch it to `ContentId`.
* Added support for `Enum` attributes
* Significantly improved performance of `.rbxm` parsing
* Support for a `$schema` field in all special JSON files (`.project.json`, `.model.json`, and `.meta.json`) ([#974])
* Projects may now manually link `Ref` properties together using `Attributes`. ([#843])

    This has two parts: using `id` or `$id` in JSON files or a `Rojo_Target` attribute, an Instance
    is given an ID. Then, that ID may be used elsewhere in the project to point to an Instance
    using an attribute named `Rojo_Target_PROP_NAME`, where `PROP_NAME` is the name of a property.

    As an example, here is a `model.json` for an ObjectValue that refers to itself:

    ```json
    {
        "id": "arbitrary string",
        "attributes": {
            "Rojo_Target_Value": "arbitrary string"
        }
    }
    ```

    This is a very rough implementation and the usage will become more ergonomic
    over time.

* Updated Undo/Redo history to be more robust ([#915])
* Added popout diff visualizer for table properties like Attributes and Tags ([#834])
* Updated Theme to use Studio colors ([#838])
* Improved patch visualizer UX ([#883])
* Added update notifications for newer compatible versions in the Studio plugin. ([#832])
* Added experimental setting for Auto Connect in playtests ([#840])
* Improved settings UI ([#886])
* `Open Scripts Externally` option can now be changed while syncing ([#911])
* The sync reminder notification will now tell you what was last synced and when ([#987])
* Fixed notification and tooltip text sometimes getting cut off ([#988])
* Projects may now specify rules for syncing files as if they had a different file extension. ([#813])

    This is specified via a new field on project files, `syncRules`:

    ```json
    {
      "syncRules": [
        {
          "pattern": "*.foo",
          "use": "text",
          "exclude": "*.exclude.foo",
        },
        {
          "pattern": "*.bar.baz",
          "use": "json",
          "suffix": ".bar.baz",
        },
      ],
      "name": "SyncRulesAreCool",
      "tree": {
        "$path": "src"
      }
    }
    ```

    The `pattern` field is a glob used to match the sync rule to files. If present, the `suffix` field allows you to specify parts of a file's name get cut off by Rojo to name the Instance, including the file extension. If it isn't specified, Rojo will only cut off the first part of the file extension, up to the first dot.

    Additionally, the `exclude` field allows files to be excluded from the sync rule if they match a pattern specified by it. If it's not present, all files that match `pattern` will be modified using the sync rule.

    The `use` field corresponds to one of the potential file type that Rojo will currently include in a project. Files that match the provided pattern will be treated as if they had the file extension for that file type.

    | `use` value    | file extension  |
    |:---------------|:----------------|
    | `serverScript` | `.server.lua`   |
    | `clientScript` | `.client.lua`   |
    | `moduleScript` | `.lua`          |
    | `json`         | `.json`         |
    | `toml`         | `.toml`         |
    | `csv`          | `.csv`          |
    | `text`         | `.txt`          |
    | `jsonModel`    | `.model.json`   |
    | `rbxm`         | `.rbxm`         |
    | `rbxmx`        | `.rbxmx`        |
    | `project`      | `.project.json` |
    | `ignore`       | None!           |

    Additionally, there are `use` values for specific script types ([#909]):

    | `use` value              | script type                            |
    |:-------------------------|:---------------------------------------|
    | `legacyServerScript`     | `Script` with `Enum.RunContext.Legacy` |
    | `legacyClientScript`     | `LocalScript`                          |
    | `runContextServerScript` | `Script` with `Enum.RunContext.Server` |
    | `runContextClientScript` | `Script` with `Enum.RunContext.Client` |
    | `pluginScript`           | `Script` with `Enum.RunContext.Plugin` |

    **All** sync rules are reset between project files, so they must be specified in each one when nesting them. This is to ensure that nothing can break other projects by changing how files are synced!

[7.5.0]: https://github.com/rojo-rbx/rojo/releases/tag/v7.5.0
[#813]: https://github.com/rojo-rbx/rojo/pull/813
[#832]: https://github.com/rojo-rbx/rojo/pull/832
[#834]: https://github.com/rojo-rbx/rojo/pull/834
[#838]: https://github.com/rojo-rbx/rojo/pull/838
[#840]: https://github.com/rojo-rbx/rojo/pull/840
[#843]: https://github.com/rojo-rbx/rojo/pull/843
[#883]: https://github.com/rojo-rbx/rojo/pull/883
[#886]: https://github.com/rojo-rbx/rojo/pull/886
[#909]: https://github.com/rojo-rbx/rojo/pull/909
[#911]: https://github.com/rojo-rbx/rojo/pull/911
[#915]: https://github.com/rojo-rbx/rojo/pull/915
[#974]: https://github.com/rojo-rbx/rojo/pull/974
[#987]: https://github.com/rojo-rbx/rojo/pull/987
[#988]: https://github.com/rojo-rbx/rojo/pull/988
[#1008]: https://github.com/rojo-rbx/rojo/pull/1008
[#1021]: https://github.com/rojo-rbx/rojo/pull/1021
[#1027]: https://github.com/rojo-rbx/rojo/pull/1027

## `7.4.4`

* Fixed issue with reading attributes from `Lighting` in new place files
* `Instance.Archivable` will now default to `true` when building a project into a binary (`rbxm`/`rbxl`) file rather than `false`.

[7.4.4]: https://github.com/rojo-rbx/rojo/releases/tag/v7.4.4

## `7.4.3`

* Fixed issue with building binary files introduced in 7.4.2
* Fixed `value of type nil cannot be converted to number` warning spam in output. [#955]

[7.4.3]: https://github.com/rojo-rbx/rojo/releases/tag/v7.4.3
[#955]: https://github.com/rojo-rbx/rojo/pull/955

## `7.4.2`

* Added Never option to Confirmation ([#893])
* Fixed removing trailing newlines ([#903])
* Updated the internal property database, correcting an issue with `SurfaceAppearance.Color` that was reported [here][Surface_Appearance_Color_1] and [here][Surface_Appearance_Color_2] ([#948])

[7.4.2]: https://github.com/rojo-rbx/rojo/releases/tag/v7.4.2
[#893]: https://github.com/rojo-rbx/rojo/pull/893
[#903]: https://github.com/rojo-rbx/rojo/pull/903
[#948]: https://github.com/rojo-rbx/rojo/pull/948
[Surface_Appearance_Color_1]: https://devforum.roblox.com/t/jailbreak-custom-character-turned-shiny-black-no-texture/3075563
[Surface_Appearance_Color_2]: https://devforum.roblox.com/t/surfaceappearance-not-displaying-correctly/3075588

## `7.4.1`

* Made the `name` field optional on project files ([#870])

    Files named `default.project.json` inherit the name of the folder they're in and all other projects
    are named as expect (e.g. `foo.project.json` becomes an Instance named `foo`)

    There is no change in behavior if `name` is set.
* Fixed incorrect results when building model pivots ([#865])
* Fixed incorrect results when serving model pivots ([#868])
* Rojo now converts any line endings to LF, preventing spurious diffs when syncing Lua files on Windows ([#854])
* Fixed Rojo plugin failing to connect when project contains certain unreadable properties ([#848])
* Fixed various cases where patch visualizer would not display sync failures ([#845], [#844])
* Fixed http error handling so Rojo can be used in Github Codespaces ([#847])

[7.4.1]: https://github.com/rojo-rbx/rojo/releases/tag/v7.4.1
[#844]: https://github.com/rojo-rbx/rojo/pull/844
[#845]: https://github.com/rojo-rbx/rojo/pull/845
[#847]: https://github.com/rojo-rbx/rojo/pull/847
[#848]: https://github.com/rojo-rbx/rojo/pull/848
[#854]: https://github.com/rojo-rbx/rojo/pull/854
[#865]: https://github.com/rojo-rbx/rojo/pull/865
[#868]: https://github.com/rojo-rbx/rojo/pull/868
[#870]: https://github.com/rojo-rbx/rojo/pull/870

## `7.4.0`

* Improved the visualization for array properties like Tags ([#829])
* Significantly improved performance of `rojo serve`, `rojo build --watch`, and `rojo sourcemap --watch` on macOS. ([#830])
* Changed `*.lua` files that init command generates to `*.luau` ([#831])
* Does not remind users to sync if the sync lock is claimed already ([#833])

[7.4.0]: https://github.com/rojo-rbx/rojo/releases/tag/v7.4.0
[#829]: https://github.com/rojo-rbx/rojo/pull/829
[#830]: https://github.com/rojo-rbx/rojo/pull/830
[#831]: https://github.com/rojo-rbx/rojo/pull/831
[#833]: https://github.com/rojo-rbx/rojo/pull/833

## `7.4.0-rc3`

* Changed `sourcemap --watch` to only generate the sourcemap when it's necessary ([#800])
* Switched script source property getter and setter to `ScriptEditorService` methods ([#801])

    This ensures that the script editor reflects any changes Rojo makes to a script while it is open in the script editor.

* Fixed issues when handling `SecurityCapabilities` values ([#803], [#807])
* Fixed Rojo plugin erroring out when attempting to sync attributes with invalid names ([#809])

[7.4.0-rc3]: https://github.com/rojo-rbx/rojo/releases/tag/v7.4.0-rc3
[#800]: https://github.com/rojo-rbx/rojo/pull/800
[#801]: https://github.com/rojo-rbx/rojo/pull/801
[#803]: https://github.com/rojo-rbx/rojo/pull/803
[#807]: https://github.com/rojo-rbx/rojo/pull/807
[#809]: https://github.com/rojo-rbx/rojo/pull/809

## `7.4.0-rc2`

* Fixed bug with parsing version for plugin validation ([#797])

[7.4.0-rc2]: https://github.com/rojo-rbx/rojo/releases/tag/v7.4.0-rc2
[#797]: https://github.com/rojo-rbx/rojo/pull/797

## `7.4.0-rc1`

### Additions

#### Project format

* Added support for `.toml` files to `$path` ([#633])
* Added support for `Font` and `CFrame` attributes ([rbx-dom#299], [rbx-dom#296])
* Added the `emitLegacyScripts` field to the project format ([#765]). The behavior is outlined below:

    | `emitLegacyScripts` Value | Action Taken by Rojo                                                                                             |
    |---------------------------|------------------------------------------------------------------------------------------------------------------|
    | false                     | Rojo emits Scripts with the appropriate `RunContext` for `*.client.lua` and `*.server.lua` files in the project. |
    | true   (default)          | Rojo emits LocalScripts and Scripts with legacy `RunContext` (same behavior as previously).                      |

    It can be used like this:

    ```json
    {
      "emitLegacyScripts": false,
      "name": "MyCoolRunContextProject",
      "tree": {
        "$path": "src"
      }
    }
    ```

* Added `Terrain` classname inference, similar to services ([#771])

    `Terrain` may now be defined in projects without using `$className`:

    ```json
    "Workspace": {
      "Terrain": {
        "$path": "path/to/terrain.rbxm"
      }
    }
    ```

* Added support for `Terrain.MaterialColors` ([#770])

    `Terrain.MaterialColors` is now represented in projects in a human readable format:

    ```json
    "Workspace": {
      "Terrain": {
        "$path": "path/to/terrain.rbxm"
        "$properties": {
          "MaterialColors": {
            "Grass": [10, 20, 30],
            "Asphalt": [40, 50, 60],
            "LeafyGrass": [255, 155, 55]
          }
        }
      }
    }
    ```

* Added better support for `Font` properties ([#731])

    `FontFace` properties may now be defined using implicit property syntax:

    ```json
    "TextBox": {
      "$className": "TextBox",
      "$properties": {
        "FontFace": {
          "family": "rbxasset://fonts/families/RobotoMono.json",
          "weight": "Thin",
          "style": "Normal"
        }
      }
    }
    ```

#### Patch visualizer and notifications

* Added a setting to control patch confirmation behavior ([#774])

    This is a new setting for controlling when the Rojo plugin prompts for confirmation before syncing. It has four options:
  * Initial (default): prompts only once for a project in a given Studio session
  * Always: always prompts for confirmation
  * Large Changes: only prompts when there are more than X changed instances. The number of instances is configurable - an additional setting for the number of instances becomes available when this option is chosen
  * Unlisted PlaceId: only prompts if the place ID is not present in servePlaceIds

* Added the ability to select Instances in patch visualizer ([#709])

    Double-clicking an instance in the patch visualizer sets Roblox Studio's selection to the instance.

* Added a sync reminder notification. ([#689])

    Rojo detects if you have previously synced to a place, and displays a notification reminding you to sync again:

    ![Rojo reminds you to sync a place that you've synced previously](https://user-images.githubusercontent.com/40185666/242397435-ccdfddf2-a63f-420c-bc18-a6e3d6455bba.png)

* Added rich Source diffs in patch visualizer ([#748])

    A "View Diff" button for script sources is now present in the patch visualizer. Clicking it displays a side-by-side diff of the script changes:

    ![The patch visualizer contains a "view diff" button](https://user-images.githubusercontent.com/40185666/256065992-3f03558f-84b0-45a1-80eb-901f348cf067.png)

    ![The "View Diff" button opens a widget that displays a diff](https://user-images.githubusercontent.com/40185666/256066084-1d9d8fe8-7dad-4ee7-a542-b4aee35a5644.png)

* Patch visualizer now indicates what changes failed to apply. ([#717])

    A clickable warning label is displayed when the Rojo plugin is unable to apply changes. Clicking the label displays precise information about which changes failed:

    ![Patch visualizer displays a clickable warning label when changes fail to apply](https://user-images.githubusercontent.com/40185666/252063660-f08399ef-1e16-4f1c-bed8-552821f98cef.png)

#### Miscellaneous

* Added `plugin` flag to the `build` command that outputs to the local plugins folder ([#735])

    This is a flag that builds a Rojo project into Roblox Studio's plugins directory. This allows you to build a Rojo project and load it into Studio as a plugin without having to type the full path to the plugins directory. It can be used like this: `rojo build <PATH-TO-PROJECT> --plugin <FILE-NAME>`

* Added new plugin template to the `init` command ([#738])

    This is a new template geared towards plugins. It is similar to the model template, but creates a `Script` instead of a `ModuleScript` in the `src` directory. It can be used like this: `rojo init --kind plugin`

* Added protection against syncing non-place projects as a place. ([#691])
* Add buttons for navigation on the Connected page ([#722])

### Fixes

* Significantly improved performance of `rojo sourcemap` ([#668])
* Fixed the diff visualizer of connected sessions. ([#674])
* Fixed disconnected session activity. ([#675])
* Skip confirming patches that contain only a datamodel name change. ([#688])
* Fix Rojo breaking when users undo/redo in Studio ([#708])
* Improve tooltip behavior ([#723])
* Better settings controls ([#725])
* Rework patch visualizer with many fixes and improvements ([#713], [#726], [#755])

[7.4.0-rc1]: https://github.com/rojo-rbx/rojo/releases/tag/v7.4.0-rc1
[#633]: https://github.com/rojo-rbx/rojo/pull/633
[#668]: https://github.com/rojo-rbx/rojo/pull/668
[#674]: https://github.com/rojo-rbx/rojo/pull/674
[#675]: https://github.com/rojo-rbx/rojo/pull/675
[#688]: https://github.com/rojo-rbx/rojo/pull/688
[#689]: https://github.com/rojo-rbx/rojo/pull/689
[#691]: https://github.com/rojo-rbx/rojo/pull/691
[#708]: https://github.com/rojo-rbx/rojo/pull/708
[#709]: https://github.com/rojo-rbx/rojo/pull/709
[#713]: https://github.com/rojo-rbx/rojo/pull/713
[#717]: https://github.com/rojo-rbx/rojo/pull/717
[#722]: https://github.com/rojo-rbx/rojo/pull/722
[#723]: https://github.com/rojo-rbx/rojo/pull/723
[#725]: https://github.com/rojo-rbx/rojo/pull/725
[#726]: https://github.com/rojo-rbx/rojo/pull/726
[#731]: https://github.com/rojo-rbx/rojo/pull/731
[#735]: https://github.com/rojo-rbx/rojo/pull/735
[#738]: https://github.com/rojo-rbx/rojo/pull/738
[#748]: https://github.com/rojo-rbx/rojo/pull/748
[#755]: https://github.com/rojo-rbx/rojo/pull/755
[#765]: https://github.com/rojo-rbx/rojo/pull/765
[#770]: https://github.com/rojo-rbx/rojo/pull/770
[#771]: https://github.com/rojo-rbx/rojo/pull/771
[#774]: https://github.com/rojo-rbx/rojo/pull/774
[rbx-dom#296]: https://github.com/rojo-rbx/rbx-dom/pull/296
[rbx-dom#299]: https://github.com/rojo-rbx/rbx-dom/pull/299

## `7.3.0`

* Added `$attributes` to project format. ([#574])
* Added `--watch` flag to `rojo sourcemap`. ([#602])
* Added support for `init.csv` files. ([#594])
* Added real-time sync status to the Studio plugin. ([#569])
* Added support for copying error messages to the clipboard. ([#614])
* Added sync locking for Team Create. ([#590])
* Added support for specifying HTTP or HTTPS protocol in plugin. ([#642])
* Added tooltips to buttons in the Studio plugin. ([#637])
* Added visual diffs when connecting from the Studio plugin. ([#603])
* Host and port are now saved in the Studio plugin. ([#613])
* Improved padding on notifications in Studio plugin. ([#589])
* Renamed `Common` to `Shared` in the default Rojo project. ([#611])
* Reduced the minimum size of the Studio plugin widget. ([#606])
* Fixed current directory in `rojo fmt-project`. ([#581])
* Fixed errors after a session has already ended. ([#587])
* Fixed an uncommon security permission error ([#619])

[7.3.0]: https://github.com/rojo-rbx/rojo/releases/tag/v7.3.0
[#569]: https://github.com/rojo-rbx/rojo/pull/569
[#574]: https://github.com/rojo-rbx/rojo/pull/574
[#581]: https://github.com/rojo-rbx/rojo/pull/581
[#587]: https://github.com/rojo-rbx/rojo/pull/587
[#589]: https://github.com/rojo-rbx/rojo/pull/589
[#590]: https://github.com/rojo-rbx/rojo/pull/590
[#594]: https://github.com/rojo-rbx/rojo/pull/594
[#602]: https://github.com/rojo-rbx/rojo/pull/602
[#603]: https://github.com/rojo-rbx/rojo/pull/603
[#606]: https://github.com/rojo-rbx/rojo/pull/606
[#611]: https://github.com/rojo-rbx/rojo/pull/611
[#613]: https://github.com/rojo-rbx/rojo/pull/613
[#614]: https://github.com/rojo-rbx/rojo/pull/614
[#619]: https://github.com/rojo-rbx/rojo/pull/619
[#637]: https://github.com/rojo-rbx/rojo/pull/637
[#642]: https://github.com/rojo-rbx/rojo/pull/642

## `7.2.1`

* Fixed notification sound by changing it to a generic sound. ([#566])
* Added setting to turn off sound effects. ([#568])

[7.2.1]: https://github.com/rojo-rbx/rojo/releases/tag/v7.2.1
[#566]: https://github.com/rojo-rbx/rojo/pull/566
[#568]: https://github.com/rojo-rbx/rojo/pull/568

## `7.2.0`

* Added support for `.luau` files. ([#552])
* Added support for live syncing Attributes and Tags. ([#553])
* Added notification popups in the Roblox Studio plugin. ([#540])
* Fixed `init.meta.json` when used with `init.lua` and related files. ([#549])
* Fixed incorrect output when serving from a non-default address or port ([#556])
* Fixed Linux binaries not running on systems with older glibc. ([#561])
* Added `camelCase` casing for JSON models, deprecating `PascalCase` names. ([#563])
* Switched from structopt to clap for command line argument parsing.
* Significantly improved performance of building and serving. ([#548])
* Increased minimum supported Rust version to 1.57.0. ([#564])

[7.2.0]: https://github.com/rojo-rbx/rojo/releases/tag/v7.2.0
[#540]: https://github.com/rojo-rbx/rojo/pull/540
[#548]: https://github.com/rojo-rbx/rojo/pull/548
[#549]: https://github.com/rojo-rbx/rojo/pull/549
[#552]: https://github.com/rojo-rbx/rojo/pull/552
[#553]: https://github.com/rojo-rbx/rojo/pull/553
[#556]: https://github.com/rojo-rbx/rojo/pull/556
[#561]: https://github.com/rojo-rbx/rojo/pull/561
[#563]: https://github.com/rojo-rbx/rojo/pull/563
[#564]: https://github.com/rojo-rbx/rojo/pull/564

## `7.1.1`

* Fixed sourcemap command not stripping paths correctly ([#544])
* Fixed Studio plugin settings not saving correctly.

[7.1.1]: https://github.com/rojo-rbx/rojo/releases/tag/v7.1.1
[#544]: https://github.com/rojo-rbx/rojo/pull/544

## `7.1.0`

* Added support for specifying an address to be used by default in project files. ([#507])
* Added support for optional paths in project files. ([#472])
* Added support for the new Open Cloud API when uploading. ([#504])
* Added `sourcemap` command for generating sourcemaps to feed into other tools. ([#530])
* Added PluginActions for connecting/disconnecting a session ([#537])
* Added changing toolbar icon to indicate state ([#538])

[7.1.0]: https://github.com/rojo-rbx/rojo/releases/tag/v7.1.0
[#472]: https://github.com/rojo-rbx/rojo/pull/472
[#504]: https://github.com/rojo-rbx/rojo/pull/504
[#507]: https://github.com/rojo-rbx/rojo/pull/507
[#530]: https://github.com/rojo-rbx/rojo/pull/530
[#537]: https://github.com/rojo-rbx/rojo/pull/537
[#538]: https://github.com/rojo-rbx/rojo/pull/538

## `7.0.0`

* Fixed Rojo's interactions with properties enabled by FFlags that are not yet enabled. ([#493])
* Improved output in Roblox Studio plugin when bad property data is encountered.
* Reintroduced support for CFrame shorthand syntax in Rojo project and `.meta.json` files, matching Rojo 6. ([#430])
* Connection settings are now remembered when reconnecting in Roblox Studio. ([#500])
* Updated reflection database to Roblox v503.

[7.0.0]: https://github.com/rojo-rbx/rojo/releases/tag/v7.0.0
[#430]: https://github.com/rojo-rbx/rojo/issues/430
[#493]: https://github.com/rojo-rbx/rojo/pull/493
[#500]: https://github.com/rojo-rbx/rojo/pull/500

## `7.0.0-rc.3`

This is the last release candidate for Rojo 7. In an effort to get Rojo 7 out the door, we'll be freezing features from here on out, something we should've done a couple months ago.

Expect to see Rojo 7 stable soon!

* Added support for writing `Tags` in project files, model files, and meta files. ([#484])
* Adjusted Studio plugin colors to match Roblox Studio palette. ([#482])
* Improved experimental two-way sync feature by batching changes. ([#478])

[7.0.0-rc.3]: https://github.com/rojo-rbx/rojo/releases/tag/v7.0.0-rc.3
[#478]: https://github.com/rojo-rbx/rojo/pull/478
[#482]: https://github.com/rojo-rbx/rojo/pull/482
[#484]: https://github.com/rojo-rbx/rojo/pull/484

## `7.0.0-rc.2`

(Botched release due to Git mishap, oops!)

## `7.0.0-rc.1`

In Rojo 6 and previous Rojo 7 alphas, an explicit Vector3 property would be written like this:

```json
{
    "className": "Part",
    "properties": {
        "Position": {
            "Type": "Vector3",
            "Value": [1, 2, 3]
        }
    }
}
```

For Rojo 7, this will need to be changed to:

```json
{
    "className": "Part",
    "properties": {
        "Position": {
            "Vector3": [1, 2, 3]
        }
    }
}
```

The shorthand property format that most users use is not impacted. For reference, it looks like this:

```json
{
    "className": "Part",
    "properties": {
        "Position": [1, 2, 3]
    }
}
```

* Major breaking change: changed property syntax for project files; shorthand syntax is unchanged.
* Added the `fmt-project` subcommand for formatting Rojo project files.
* Improved error output for many subcommands.
* Updated to stable versions of rbx-dom libraries.
* Updated async infrastructure, which should fix a handful of bugs. ([#459])
* Fixed syncing refs in the Roblox Studio plugin ([#462], [#466])
* Added support for long paths on Windows. ([#464])

[7.0.0-rc.1]: https://github.com/rojo-rbx/rojo/releases/tag/v7.0.0-rc.1
[#459]: https://github.com/rojo-rbx/rojo/pull/459
[#462]: https://github.com/rojo-rbx/rojo/pull/462
[#464]: https://github.com/rojo-rbx/rojo/pull/464
[#466]: https://github.com/rojo-rbx/rojo/pull/466

## `7.0.0-alpha.4`

* Added the `gameId` and `placeId` optional properties to project files.

  * When connecting from the Rojo Roblox Studio plugin, Rojo will set the game and place ID of the current place to these values, if set.
  * This is equivalent to running `game:SetUniverseId(...)` and `game:SetPlaceId(...)` from the command bar in Studio.
* Added "EXPERIMENTAL!" label to two-way sync toggle in Rojo's Roblox Studio plugin.
* Fixed `Name` and `Parent` properties being allowed in Rojo projects. ([#413])
* Fixed "Open Scripts Externally" feature crashing Studio. ([#369])
* Empty `.model.json` files will no longer cause errors. ([#420])
* When specifying `$path` on a service, Rojo now keeps the correct class name. ([#331])
* Improved error messages for misconfigured projects.

[7.0.0-alpha.4]: https://github.com/rojo-rbx/rojo/releases/tag/v7.0.0-alpha.4
[#331]: https://github.com/rojo-rbx/rojo/issues/331
[#369]: https://github.com/rojo-rbx/rojo/issues/369
[#413]: https://github.com/rojo-rbx/rojo/pull/413
[#420]: https://github.com/rojo-rbx/rojo/pull/420

## `7.0.0-alpha.3`

* Updated dependencies, fixing `OptionalCoordinateFrame`-related issues.
* Added `--address` flag to `rojo serve` to allow for external connections. ([#403])

[7.0.0-alpha.3]: https://github.com/rojo-rbx/rojo/releases/tag/v7.0.0-alpha.3
[#403]: https://github.com/rojo-rbx/rojo/pull/403

## `7.0.0-alpha.2`

* Fixed incorrect protocol version between the client and server.

[7.0.0-alpha.2]: https://github.com/rojo-rbx/rojo/releases/tag/v7.0.0-alpha.2

## `7.0.0-alpha.1`

This release includes a brand new implementation of the Roblox DOM. It brings performance improvements, much better support for `rbxl` and `rbxm` files, and a better internal API.

* Added support for all remaining property types.
* Added support for the entire Roblox binary model format.
* Changed `rojo upload` to upload binary places and models instead of XML.
  * This should make using `rojo upload` much more feasible for large places.
* **Breaking**: Changed format of some types of values in `project.json`, `model.json`, and `meta.json` files.
  * This should impact few projects. See [this file][allValues.json] for new examples of each property type.

Formatting of types will change more before the stable release of Rojo 7. We're hoping to use this opportunity to normalize some of the case inconsistency introduced in Rojo 0.5.

[7.0.0-alpha.1]: https://github.com/rojo-rbx/rojo/releases/tag/v7.0.0-alpha.1
[allValues.json]: https://github.com/rojo-rbx/rojo/blob/f4a790eb50b74e482000bad1dcfe22533992fb20/plugin/rbx_dom_lua/src/allValues.json

## `6.0.2`

* Fixed `rojo upload` to handle CSRF challenges.

[6.0.2]: https://github.com/rojo-rbx/rojo/releases/tag/v6.0.2

## `6.0.1`

* Fixed `rojo upload` requests being rejected by Roblox

[6.0.1]: https://github.com/rojo-rbx/rojo/releases/tag/v6.0.1

## `6.0.0`

* Improved server error messages
  * The server will now keep running in more error cases
* Fixed Rojo being unable to diff ClassName changes

[6.0.0]: https://github.com/rojo-rbx/rojo/releases/tag/v6.0.0

## `6.0.0-rc.4`

* Added brand new Rojo UI ([#367])
* Added `projectName` to `/api/rojo` output.

[6.0.0-rc.4]: https://github.com/rojo-rbx/rojo/releases/tag/v6.0.0-rc.4
[#367]: https://github.com/rojo-rbx/rojo/pull/367

## `6.0.0-rc.3`

* Fixed the Rojo plugin attempting to write the non-scriptable properties `Instance.SourceAssetId` and `HttpServer.HttpEnabled`.
* Fixed the Rojo plugin's handling of null referents.

[6.0.0-rc.3]: https://github.com/rojo-rbx/rojo/releases/tag/v6.0.0-rc.3

## `6.0.0-rc.2`

* Fixed crash when malformed CSV files are put into a project. ([#310])
* Fixed incorrect string escaping when producing Lua code from JSON files. ([#314])
* Fixed performance issues introduced in Rojo 6.0.0-rc.1. ([#317])
* Fixed `rojo plugin install` subcommand failing for everyone except Rojo developers. ([#320])
* Updated default place template to take advantage of [#210].
* Enabled glob ignore patterns by default and removed the `unstable_glob_ignore` feature.
  * `globIgnorePaths` can be set on a project to a list of globs to ignore.
* The Rojo plugin now completes as much as it can from a patch without disconnecting. Warnings are shown in the console.
* Fixed 6.0.0-rc.1 regression causing instances that changed ClassName to instead... not change ClassName.

[6.0.0-rc.2]: https://github.com/rojo-rbx/rojo/releases/tag/v6.0.0-rc.2
[#210]: https://github.com/rojo-rbx/rojo/pull/210
[#310]: https://github.com/rojo-rbx/rojo/issues/310
[#314]: https://github.com/rojo-rbx/rojo/issues/314
[#317]: https://github.com/rojo-rbx/rojo/issues/317
[#320]: https://github.com/rojo-rbx/rojo/issues/320

## `6.0.0-rc.1`

This release jumped from 0.6.0 to 6.0.0. Rojo has been in use in production for many users for quite a long times, and so 6.0 is a more accurate reflection of Rojo's version than a pre-1.0 version.

* Added basic settings panel to plugin, with two settings:
  * "Open Scripts Externally": When enabled, opening a script in Studio will instead open it in your default text editor.
  * "Two-Way Sync": When enabled, Rojo will attempt to save changes to your place back to the filesystem. **Very early feature, very broken, beware!**
* Added `--color` option to force-enable or force-disable color in Rojo's output.
* Added support for turning `.json` files into `ModuleScript` instances ([#308])
* Added `rojo plugin install` and `rojo plugin uninstall` to allow Rojo to manage its Roblox Studio plugin. ([#304])
* Class names no longer need to be specified for Roblox services in Rojo projects. ([#210])
* The server half of **experimental** two-way sync is now enabled by default.
* Increased default logging verbosity in commands like `rojo build`.
* Rojo now requires a project file again, just like 0.5.4.

[6.0.0-rc.1]: https://github.com/rojo-rbx/rojo/releases/tag/v6.0.0-rc.1
[#304]: https://github.com/rojo-rbx/rojo/pull/304
[#308]: https://github.com/rojo-rbx/rojo/pull/308

## `0.6.0-alpha.3`

* Added `--watch` argument to `rojo build`. ([#284])
* Added dark theme support to plugin. ([#241])
* Added a revamped `rojo init` command, which will now create more complete projects.
* Added the `rojo doc` command, which opens Rojo's documentation in your browser.
* Fixed many crashes from malformed projects and filesystem edge cases in `rojo serve`.
* Simplified filesystem access code dramatically.
* Improved error reporting and logging across the board.
  * Log messages have a less noisy prefix.
  * Any thread panicking now causes Rojo to abort instead of existing as a zombie.
  * Errors now have a list of causes, helping make many errors more clear.

[0.6.0-alpha.3]: https://github.com/rojo-rbx/rojo/releases/tag/v0.6.0-alpha.3
[#241]: https://github.com/rojo-rbx/rojo/issues/241
[#284]: https://github.com/rojo-rbx/rojo/pull/284

## `0.6.0-alpha.2`

* Fixed `rojo upload` command always uploading models.
* Removed `--kind` parameter to `rojo upload`; Rojo now automatically uploads the correct kind of asset based on your project file.

[0.6.0-alpha.2]: https://github.com/rojo-rbx/rojo/releases/tag/v0.6.0-alpha.2

## `0.5.4`

This is a general maintenance release for the Rojo 0.5.x release series.

* Updated reflection database and other dependencies.
* First stable release with binaries for macOS and Linux.

[0.5.4]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.4

## `0.6.0-alpha.1`

### General

* Added support for nested project files. ([#95])
* Added project file hot-reloading. ([#10])
* Fixed Rojo dropping Ref properties ([#142])
  * This means that properties like `PrimaryPart` now work!
* Improved live sync protocol to reduce round-trips and improve syncing consistency.
* Improved support for binary model files and places.

### Command Line

* Added `--verbose`/`-v` flag, which can be specified multiple times to increase verbosity.
* Added support for automatically finding Roblox Studio's auth cookie for `rojo upload` on Windows.
* Added support for building, serving and uploading sources that aren't Rojo projects.
* Improved feedback from `rojo serve`.
* Removed support for legacy `roblox-project.json` projects, deprecated in an early Rojo 0.5.0 alpha.
* Rojo no longer traverses directories upwards looking for project files.
  * Though undocumented, Rojo 0.5.x will search for a project file contained in any ancestor folders. This feature was removed to better support other 0.6.x features.

### Roblox Studio Plugin

* Added "connecting" state to improve experience when live syncing.
* Added "error" state to show errors in a place that isn't the output panel.
* Improved diagnostics for when the Rojo plugin cannot create an instance.

[0.6.0-alpha.1]: https://github.com/rojo-rbx/rojo/releases/tag/v0.6.0-alpha.1
[#10]: https://github.com/rojo-rbx/rojo/issues/10
[#95]: https://github.com/rojo-rbx/rojo/issues/95
[#142]: https://github.com/rojo-rbx/rojo/issues/142

## `0.5.3`

* Fixed an issue where Rojo would throw an error when encountering recently-added instance classes.

[0.5.3]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.3

## `0.5.2`

* Fixed an issue where `LocalizationTable` instances would have their column order randomized. ([#173])

[0.5.2]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.2
[#173]: https://github.com/rojo-rbx/rojo/issues/173

## `0.5.1`

* Fixed an issue where Rojo would drop changes if they happened too quickly ([#252])
* Improved diagnostics for when the Rojo plugin cannot create an instance.
* Updated dependencies
  * This brings Rojo's reflection database from client release 395 to client release 404.

[0.5.1]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.1
[#252]: https://github.com/rojo-rbx/rojo/issues/252

## `0.5.0`

* Changed `.model.json` naming, which may require projects to migrate ambiguous cases:
  * The file name now takes precedence over the `Name` field in the model, like Rojo 0.4.x.
  * The `Name` field of the top-level instance is now optional. It's recommended that you remove it from your models.
  * Rojo will emit a warning when `Name` is specified and does not match the name from the file.
* Fixed `Rect` values being set to `0, 0, 0, 0` when synced with the Rojo plugin. ([#201])
* Fixed live-syncing of `PhysicalProperties`, `NumberSequence`, and `ColorSequence` values

[0.5.0]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0
[#201]: https://github.com/rojo-rbx/rojo/issues/201

## `0.5.0-alpha.13`

* Bumped minimum Rust version to 1.34.0.
* Fixed default port documentation in `rojo serve --help` ([#219])
* Fixed BrickColor support by upgrading Roblox-related dependencies

[0.5.0-alpha.13]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.13
[#219]: https://github.com/rojo-rbx/rojo/issues/219

## `0.5.0-alpha.12`

* Added `.meta.json` files
  * `init.meta.json` files replace `init.model.json` files from Rojo 0.4.x ([#183])
  * Other `.meta.json` files allow attaching extra data to other files ([#189])
* Added support for infinite and NaN values in types like `Vector2` when building models and places.
  * These types aren't supported for live-syncing yet due to limitations around JSON encoding.
* Added support for using `SharedString` values when building XML models and places.
* Added support for live-syncing `CollectionService` tags.
* Added a warning when building binary place files, since they're still experimental and have bugs.
* Added a warning when trying to use Rojo 0.5.x with a Rojo 0.4.x-only project.
* Added a warning when a Rojo project contains keys that start with `$`, which are reserved names. ([#191])
* Rojo now throws an error if unknown keys are found most files.
* Added an icon to the plugin's toolbar button
* Changed the plugin to use a docking widget for all UI.
* Changed the plugin to ignore unknown properties when live-syncing.
  * Rojo's approach to this problem might change later, like with a strict model mode ([#190]) or another approach.
* Upgraded to reflection database from client release 388.
* Updated Rojo's branding to shift the color palette to make it work better on dark backgrounds

[0.5.0-alpha.12]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.12
[#183]: https://github.com/rojo-rbx/rojo/pull/183
[#189]: https://github.com/rojo-rbx/rojo/pull/189
[#190]: https://github.com/rojo-rbx/rojo/issues/190
[#191]: https://github.com/rojo-rbx/rojo/issues/191

## `0.5.0-alpha.11`

* Added support for implicit property values in JSON model files ([#154])
* `Content` properties can now be specified in projects and model files as regular string literals.
* Added support for `BrickColor` properties.
* Added support for properties added in client release 384, like `Lighting.Technology` being set to `"ShadowMap"`.
* Improved performance when working with XML models and places
* Fixed serializing empty `Content` properties as XML
* Fixed serializing infinite and NaN floating point properties in XML
* Improved compatibility with XML models
* Plugin should now be able to live-sync more properties, and ignore ones it can't, like `Lighting.Technology`.

[0.5.0-alpha.11]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.11
[#154]: https://github.com/rojo-rbx/rojo/pull/154

## `0.5.0-alpha.10`
* This release was a dud due to [#176] and was rolled back.

[#176]: https://github.com/rojo-rbx/rojo/issues/176

## `0.5.0-alpha.9`

* Changed `rojo build` to use buffered I/O, which can make it up to 2x faster in some cases.
  * Building [*Road Not Taken*](https://github.com/LPGhatguy/roads) to an `rbxlx` file dropped from 150ms to 70ms on my machine
* Fixed `LocalizationTable` instances being made from `csv` files incorrectly interpreting empty rows and columns. ([#149])
* Fixed CSV files with entries that parse as numbers causing Rojo to panic. ([#152])
* Improved error messages when malformed CSV files are found in a Rojo project.

[0.5.0-alpha.9]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.9
[#149]: https://github.com/rojo-rbx/rojo/pull/149
[#152]: https://github.com/rojo-rbx/rojo/pull/152

## `0.5.0-alpha.8`

* Added support for a bunch of new types when dealing with XML model/place files:
  * `ColorSequence`
  * `Float64`
  * `Int64`
  * `NumberRange`
  * `NumberSequence`
  * `PhysicalProperties`
  * `Ray`
  * `Rect`
  * `Ref`
* Improved server instance ordering behavior when files are added during a live session ([#135])
* Fixed error being thrown when trying to unload the Rojo plugin.
* Added partial fix for [#141] for `Lighting.Technology`, which should restore live sync functionality for the default project file.

[0.5.0-alpha.8]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.8
[#135]: https://github.com/rojo-rbx/rojo/pull/135
[#141]: https://github.com/rojo-rbx/rojo/issues/141

## `0.5.0-alpha.6`

* Fixed `rojo init` giving unexpected results by upgrading to `rbx_dom_weak` 1.1.0
* Fixed live server not responding when the Rojo plugin is connected ([#133])
* Updated default place file:
  * Improved default properties to be closer to Studio's built-in 'Baseplate' template
  * Added a baseplate to the project file (Thanks, [@AmaranthineCodices](https://github.com/AmaranthineCodices/)!)
* Added more type support to Rojo plugin
* Fixed some cases where the Rojo plugin would leave around objects that it knows should be deleted
* Updated plugin to correctly listen to `Plugin.Unloading` when installing or uninstalling new plugins

[0.5.0-alpha.6]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.6
[#133]: https://github.com/rojo-rbx/rojo/issues/133

## `0.5.0-alpha.5`

* Upgraded core dependencies, which improves compatibility for lots of instance types
  * Upgraded from `rbx_tree` 0.2.0 to `rbx_dom_weak` 1.0.0
  * Upgraded from `rbx_xml` 0.2.0 to `rbx_xml` 0.4.0
  * Upgraded from `rbx_binary` 0.2.0 to `rbx_binary` 0.4.0
* Added support for non-primitive types in the Rojo plugin.
  * Types like `Color3` and `CFrame` can now be updated live!
* Fixed plugin assets flashing in on first load ([#121])
* Changed Rojo's HTTP server from Rouille to Hyper, which reduced the release size by around a megabyte.
* Added property type inference to projects, which makes specifying services a lot easier ([#130])
* Made error messages from invalid and missing files more user-friendly

[0.5.0-alpha.5]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.5
[#121]: https://github.com/rojo-rbx/rojo/issues/121
[#130]: https://github.com/rojo-rbx/rojo/pull/130

## `0.5.0-alpha.4`

* Added support for nested partitions ([#102])
* Added support for 'transmuting' partitions ([#112])
* Added support for aliasing filesystem paths ([#105])
* Changed Windows builds to statically link the CRT ([#89])

[0.5.0-alpha.4]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.4
[#89]: https://github.com/rojo-rbx/rojo/issues/89
[#102]: https://github.com/rojo-rbx/rojo/issues/102
[#105]: https://github.com/rojo-rbx/rojo/issues/105
[#112]: https://github.com/rojo-rbx/rojo/issues/112

## `0.5.0-alpha.3`

* Changed default project file name from `roblox-project.json` to `default.project.json` ([#120])
  * The old file name will still be supported until 0.5.0 is fully released.
* Added warning when loading project files that don't end in `.project.json`
  * This new extension enables Rojo to distinguish project files from random JSON files, which is necessary to support nested projects.
* Added new (empty) diagnostic page served from the server
* Added better error messages for when a file is missing that's referenced by a Rojo project
* Added support for visualization endpoints returning GraphViz source when Dot is not available
* Fixed an in-memory filesystem regression introduced recently ([#119])

[0.5.0-alpha.3]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.3
[#119]: https://github.com/rojo-rbx/rojo/pull/119
[#120]: https://github.com/rojo-rbx/rojo/pull/120

## `0.5.0-alpha.2`

* Added support for `.model.json` files, compatible with 0.4.x
* Fixed in-memory filesystem not handling out-of-order filesystem change events
* Fixed long-polling error caused by a promise mixup ([#110])

[0.5.0-alpha.2]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.2
[#110]: https://github.com/rojo-rbx/rojo/issues/110

## `0.5.0-alpha.1`

* Changed plugin UI to be way prettier
  * Thanks to [Reselim](https://github.com/Reselim) for the design!
* Changed plugin error messages to be a little more useful
* Removed unused 'Config' button in plugin UI
* Fixed bug where bad server responses could cause the plugin to be in a bad state
* Upgraded to rbx\_tree, rbx\_xml, and rbx\_binary 0.2.0, which dramatically expands the kinds of properties that Rojo can handle, especially in XML.

[0.5.0-alpha.1]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.1

## `0.5.0-alpha.0`

* "Epiphany" rewrite, in progress since the beginning of time
* New live sync protocol
  * Uses HTTP long polling to reduce request count and improve responsiveness
* New project format
  * Hierarchical, preventing overlapping partitions
* Added `rojo build` command
  * Generates `rbxm`, `rbxmx`, `rbxl`, or `rbxlx` files out of your project
  * Usage: `rojo build <PROJECT> --output <OUTPUT>.rbxm`
* Added `rojo upload` command
  * Generates and uploads a place or model to roblox.com out of your project
  * Usage: `rojo upload <PROJECT> --cookie "<ROBLOSECURITY>" --asset_id <PLACE_ID>`
* New plugin
  * Only one button now, "Connect"
  * New UI to pick server address and port
  * Better error reporting
* Added support for `.csv` files turning into `LocalizationTable` instances
* Added support for `.txt` files turning into `StringValue` instances
* Added debug visualization code to diagnose problems
  * `/visualize/rbx` and `/visualize/imfs` show instance and file state respectively; they require GraphViz to be installed on your machine.
* Added optional place ID restrictions to project files
  * This helps prevent syncing in content to the wrong place
  * Multiple places can be specified, like when building a multi-place game
* Added support for specifying properties on services in project files

[0.5.0-alpha.0]: https://github.com/rojo-rbx/rojo/releases/tag/v0.5.0-alpha.0

## `0.4.13`

* When `rojo.json` points to a file or directory that does not exist, Rojo now issues a warning instead of throwing an error and exiting

[0.4.13]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.13

## `0.4.12`

* Fixed obscure assertion failure when renaming or deleting files ([#78])
* Added a `PluginAction` for the sync in command, which should help with some automation scripts ([#80])

[0.4.12]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.12
[#78]: https://github.com/rojo-rbx/rojo/issues/78
[#80]: https://github.com/rojo-rbx/rojo/pull/80

## `0.4.11`

* Defensively insert existing instances into RouteMap; should fix most duplication cases when syncing into existing trees.
* Fixed incorrect synchronization from `Plugin:_pull` that would cause polling to create issues
* Fixed incorrect file routes being assigned to `init.lua` and `init.model.json` files
* Untangled route handling-internals slightly

[0.4.11]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.11

## `0.4.10`

* Added support for `init.model.json` files, which enable versioning `Tool` instances (among other things) with Rojo. ([#66])
* Fixed obscure error when syncing into an invalid service.
* Fixed multiple sync processes occurring when a server ID mismatch is detected.

[0.4.10]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.10
[#66]: https://github.com/rojo-rbx/rojo/issues/66

## `0.4.9`

* Fixed warning when renaming or removing files that would sometimes corrupt the instance cache ([#72])
* JSON models are no longer as strict -- `Children` and `Properties` are now optional.

[0.4.9]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.9
[#72]: https://github.com/rojo-rbx/rojo/pull/72

## `0.4.8`

* Hotfix to prevent errors from being thrown when objects managed by Rojo are deleted

[0.4.8]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.8

## `0.4.7`

* Added icons to the Rojo plugin, made by [@Vorlias](https://github.com/Vorlias)! ([#70])
* Server will now issue a warning if no partitions are specified in `rojo serve` ([#40])

[0.4.7]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.7
[#40]: https://github.com/rojo-rbx/rojo/issues/40
[#70]: https://github.com/rojo-rbx/rojo/pull/70

## `0.4.6`

* Rojo handles being restarted by Roblox Studio more gracefully ([#67])
* Folders should no longer get collapsed when syncing occurs.
* **Significant** robustness improvements with regards to caching.
  * **This should catch all existing script duplication bugs.**
  * If there are any bugs with script duplication or caching in the future, restarting the Rojo server process will fix them for that session.
* Fixed message in plugin not being prefixed with `Rojo:`.

[0.4.6]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.6
[#67]: https://github.com/rojo-rbx/rojo/issues/67

## `0.4.5`

* Rojo messages are now prefixed with `Rojo:` to make them stand out in the output more.
* Fixed server to notice file changes *much* more quickly. (200ms vs 1000ms)
* Server now lists name of project when starting up.
* Rojo now throws an error if no project file is found. ([#63])
* Fixed multiple sync operations occuring at the same time. ([#61])
* Partitions targeting files directly now work as expected. ([#57])

[0.4.5]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.5
[#57]: https://github.com/rojo-rbx/rojo/issues/57
[#61]: https://github.com/rojo-rbx/rojo/issues/61
[#63]: https://github.com/rojo-rbx/rojo/issues/63

## `0.4.4`

* Fix small regression introduced in 0.4.3

[0.4.4]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.4

## `0.4.3`

* Plugin now automatically selects `HttpService` if it determines that HTTP isn't enabled ([#58])
* Plugin now has much more robust handling and will wipe all state when the server changes.
  * This should fix issues that would otherwise be solved by restarting Roblox Studio.

[0.4.3]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.3
[#58]: https://github.com/rojo-rbx/rojo/pull/58

## `0.4.2`

* Fixed final case of duplicated instance insertion, caused by reconciled instances not being inserted into `RouteMap`.
  * The reconciler is still not a perfect solution, especially if script instances get moved around without being destroyed. I don't think this can be fixed before a big refactor.

[0.4.2]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.2

## `0.4.1`

* Merged plugin repository into main Rojo repository for easier tracking.
* Improved `RouteMap` object tracking; this should fix some cases of duplicated instances being synced into the tree.

[0.4.1]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.1

## `0.4.0`

* Protocol version 1, which shifts more responsibility onto the server
  * This is a **major breaking** change!
  * The server now has a content of 'filter plugins', which transform data at various stages in the pipeline
  * The server now exposes Roblox instance objects instead of file contents, which lines up with how `rojo pack` will work, and paves the way for more robust syncing.
* Added `*.model.json` files, which let you embed small Roblox objects into your Rojo tree.
* Improved error messages in some cases ([#46])

[0.4.0]: https://github.com/rojo-rbx/rojo/releases/tag/v0.4.0
[#46]: https://github.com/rojo-rbx/rojo/issues/46

## `0.3.2`

* Fixed `rojo serve` failing to correctly construct an absolute root path when passed as an argument
* Fixed intense CPU usage when running `rojo serve`

[0.3.2]: https://github.com/rojo-rbx/rojo/releases/tag/v0.3.2

## `0.3.1`

* Improved error reporting when invalid JSON is found in a `rojo.json` project
  * These messages are passed on from Serde

[0.3.1]: https://github.com/rojo-rbx/rojo/releases/tag/v0.3.1

## `0.3.0`

* Factored out the plugin into a separate repository
* Fixed server when using a file as a partition
  * Previously, trailing slashes were put on the end of a partition even if the read request was an empty string. This broke file reading on Windows when a partition pointed to a file instead of a directory!
* Started running automatic tests on Travis CI ([#9])

[0.3.0]: https://github.com/rojo-rbx/rojo/releases/tag/v0.3.0
[#9]: https://github.com/rojo-rbx/rojo/pull/9

## `0.2.3`

* Plugin only release
* Tightened `init` file rules to only match script files
  * Previously, Rojo would sometimes pick up the wrong file when syncing

[0.2.3]: https://github.com/rojo-rbx/rojo/releases/tag/v0.2.3

## `0.2.2`

* Plugin only release
* Fixed broken reconciliation behavior with `init` files

[0.2.2]: https://github.com/rojo-rbx/rojo/releases/tag/v0.2.2

## `0.2.1`

* Plugin only release
* Changes default port to 8000

[0.2.1]: https://github.com/rojo-rbx/rojo/releases/tag/v0.2.1

## `0.2.0`

* Support for `init.lua` like rbxfs and rbxpacker
* More robust syncing with a new reconciler

[0.2.0]: https://github.com/rojo-rbx/rojo/releases/tag/v0.2.0

## `0.1.0`

* Initial release, functionally very similar to [rbxfs](https://github.com/LPGhatguy/rbxfs)

[0.1.0]: https://github.com/rojo-rbx/rojo/releases/tag/v0.1.0
