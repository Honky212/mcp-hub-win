# Full MCP Skills Extension Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Implement cataloged, integrity-checked, dynamically discoverable, selectable, and version-pinnable MCP Skills for `mcp-hub-win`.

**Architecture:** The MCP client discovers `io.modelcontextprotocol/skills` through paginated `skills/list`, parses static manifests and recursively walks `"dynamic"` directories through `resources/directory/read`. The catalog stores each canonical skill and its files directly, marks digest conflicts unavailable, and resolves Profile selections with optional Server qualification and entry-file digest pins before writing verified exports.

**Tech Stack:** Rust 2024, existing `rmcp` client and `CustomRequest`, `serde_json`, SHA-256, existing SQLite catalog, Profile JSON, Axum-authenticated fixture.

## Global Constraints

- Skills extension name is exactly `io.modelcontextprotocol/skills`.
- `directoryRead` is used only when its capability value is boolean `true`.
- Static manifest file arrays require a valid `sha256:<64 lowercase hex>` digest and an unsigned integer size for every file.
- The skill entry URI must end in `/SKILL.md` and appear in its own static file array.
- Dynamic directory walks accept files and `inode/directory`; each returned URI must be a direct child of the requested directory.
- Directory pagination follows cursors, rejects cursor cycles, and stops after 100,000 entries per skill.
- Duplicate file declarations with equal digest and size are deduplicated.
- Any conflicting digest or size marks every owner of that URI unavailable with a typed diagnostic.
- Profile selection syntax is `[server:]skill[@sha256:<64hex>]`.
- Unqualified duplicate skill names are an ambiguity error; users must qualify them with `server:skill`.
- A digest pin applies to the skill entry file `SKILL.md`.
- Export verifies every declared size and digest again before writing and never follows unsafe relative paths.
- The original resource-backed `skill://.../SKILL.md` fallback remains available when the extension is absent.
- Existing Profile JSON containing plain strings remains readable.
- All new tests run locally and make no external network requests.

---

## Task 1: Extend the Skill Domain Model and Profile Selectors

**Files:**
- Modify: `crates/mcp-hub-core/src/model.rs`
- Modify: `crates/mcp-hub-core/src/skills.rs`
- Modify: `crates/mcp-hub-core/src/catalog.rs`
- Test: inline tests in `skills.rs` and `catalog.rs`

**Interfaces:**
- Produces `SkillSelection::{server, name, sha256}` with canonical serialization `[server:]skill[@sha256:<hex>]`.
- Produces `SkillStatus::{Available, Conflict}`.
- Produces `SkillFileRecord { uri, relative_path, sha256, size, name, description, mime_type }`.
- Extends `SkillRecord` with `frontmatter`, `files`, `status`, and `diagnostics` using serde defaults for old catalog rows.
- Produces `SkillProfileStore::{enable, disable}` consuming `SkillSelection`.

- [ ] **Step 1: Write failing selector and legacy-profile tests**

```rust
#[test]
fn parses_and_serializes_qualified_pinned_selection() {
    let selection: SkillSelection =
        "docs:fixture-demo@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
            .parse()
            .unwrap();
    assert_eq!(selection.server.as_deref(), Some("docs"));
    assert_eq!(selection.name, "fixture-demo");
    assert_eq!(selection.to_string(), "docs:fixture-demo@sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef");
}

#[test]
fn loads_v01_plain_string_profile() {
    let profile: SkillProfile =
        serde_json::from_str(r#"{"name":"work","enabled_skills":["fixture-demo"]}"#)
            .unwrap();
    assert_eq!(profile.enabled_skills[0].name, "fixture-demo");
}
```

- [ ] **Step 2: Run tests and verify failure**

Run:

```powershell
cargo test -p mcp-hub-core skill_profile
```

Expected: `SkillSelection`, `SkillStatus`, and new `SkillRecord` fields do not exist.

- [ ] **Step 3: Implement the data model and backwards-compatible serde**

Serialize `SkillSelection` as its canonical string. Reject empty names, malformed Server IDs, malformed digest lengths, uppercase digest ambiguity, embedded whitespace, and multiple `@` markers.

Use `#[serde(default)]` for new `SkillRecord` fields so v0.1 catalog payloads deserialize as an available resource-backed skill.

- [ ] **Step 4: Update `CatalogStore::skill_by_name` to deterministic selection**

Replace first-row selection with `skill_by_selection(&SkillSelection)`:

1. Filter by optional Server ID and skill name.
2. Reject zero matches with `InvalidArguments`.
3. Reject more than one match without qualification with `SkillConflict`.
4. Reject a conflict-status skill with `SkillConflict`.
5. When pinned, find its `/SKILL.md` file and require exact digest equality.

- [ ] **Step 5: Verify and commit**

```powershell
cargo test -p mcp-hub-core
cargo fmt --all -- --check
git add crates/mcp-hub-core
git commit -m "feat(core): model skill files and pinned selections"
```

## Task 2: Teach the Fixture the Skills Extension

**Files:**
- Modify: `crates/mcp-hub-fixture/src/lib.rs`
- Create: `crates/mcp-hub-fixture/src/skills.rs`
- Test: `crates/mcp-hub-fixture/tests/skills_extension.rs`

**Interfaces:**
- Produces fixture custom methods `skills/list` and `resources/directory/read`.
- Produces `Fixture::with_skill_conflict(bool)`.
- Serves:
  - Static skill `fixture-demo` with `SKILL.md` and `references/guide.txt`.
  - Dynamic skill `fixture-live` with paginated directory entries.
  - Conflict mode with duplicate `SKILL.md` declarations using different digests.

- [ ] **Step 1: Add a failing extension protocol test**

Use a `ConnectedServer` and assert:

```rust
assert_eq!(snapshot.skills.len(), 2);
assert_eq!(snapshot.skills[0].name, "fixture-demo");
assert_eq!(snapshot.skills[0].files.len(), 2);
assert_eq!(snapshot.skills[1].name, "fixture-live");
assert!(snapshot.skills[1]
    .files
    .iter()
    .any(|file| file.relative_path == "references/today.txt"));
```

- [ ] **Step 2: Run the test and verify failure**

```powershell
cargo test -p mcp-hub-fixture --test skills_extension
```

Expected: current discovery reports only the resource-backed fixture skill and ignores `skills/list`.

- [ ] **Step 3: Implement capability and custom requests**

Advertise:

```rust
let mut extensions = ExtensionCapabilities::new();
extensions.insert(
    "io.modelcontextprotocol/skills".into(),
    json!({"directoryRead": true}).as_object().unwrap().clone(),
);
```

Implement `ServerHandler::on_custom_request`:

- `skills/list` returns two pages using cursor `skills-2`.
- `resources/directory/read` requires `params.uri`, supports cursor `dir-2`, and returns direct children only.
- Every static manifest file has correct digest and byte size.
- Dynamic entries exercise a file, a nested `inode/directory`, and directory pagination.

- [ ] **Step 4: Add resource reads for every fixture skill file**

Add deterministic content for:

```text
skill://fixture-demo/SKILL.md
skill://fixture-demo/references/guide.txt
skill://fixture-live/SKILL.md
skill://fixture-live/notes.txt
skill://fixture-live/references/today.txt
```

- [ ] **Step 5: Verify and commit**

```powershell
cargo test -p mcp-hub-fixture --all-targets
git add crates/mcp-hub-fixture
git commit -m "feat(fixture): serve MCP skills extension"
```

## Task 3: Discover Paginated Static Manifests and Detect Conflicts

**Files:**
- Create: `crates/mcp-hub-core/src/skill_manifest.rs`
- Modify: `crates/mcp-hub-core/src/server.rs`
- Modify: `crates/mcp-hub-core/src/catalog.rs`
- Modify: `crates/mcp-hub-core/src/lib.rs`
- Test: `crates/mcp-hub-fixture/tests/skills_extension.rs`

**Interfaces:**
- Produces `SkillManifestDocument { uri, frontmatter, resources }`.
- Produces `CatalogSnapshot::merge_extension_skills(manifests, directory_files, limits)`.
- Consumes `ServerCapabilities.extensions["io.modelcontextprotocol/skills"]`.

- [ ] **Step 1: Add failing static discovery and conflict tests**

Assert:

```rust
assert_eq!(demo.files.len(), 2);
assert_eq!(demo.status, SkillStatus::Available);
assert_eq!(demo.files[0].sha256.as_deref().unwrap().len(), 64);
```

Start the same fixture with `with_skill_conflict(true)` and assert the conflicting skill:

```rust
assert_eq!(skill.status, SkillStatus::Conflict);
assert!(skill.diagnostics.iter().any(|d| d.contains("conflicting")));
```

- [ ] **Step 2: Run the tests and verify failure**

```powershell
cargo test -p mcp-hub-fixture --test skills_extension
```

Expected: no extension manifests or conflicts are returned.

- [ ] **Step 3: Implement `skills/list` pagination**

If the extension capability exists, call `ClientRequest::CustomRequest(CustomRequest::new("skills/list", params))`.

Accept both `ServerResult::CustomResult` and a typed SDK result. Follow `nextCursor`, enforce the 4,096 cursor-cycle boundary and catalog limits.

- [ ] **Step 4: Parse and validate manifests**

For each manifest:

- Require entry URI ending in `/SKILL.md`.
- Derive stable skill name from the URI path component before `/SKILL.md`.
- Read `frontmatter.name` and `frontmatter.description` when present.
- For a static array, require valid digest and size on every file and require the entry URI to be included.
- Deduplicate repeated identical declarations.
- Mark the skill conflicted on any differing digest or size.

Merge files using canonical URI:

```rust
match existing_integrity {
    None => insert,
    Some(previous) if previous == current => {}
    Some(_) => mark_all_owners_conflicted(uri),
}
```

- [ ] **Step 5: Preserve resource-backed fallback**

When no extension is advertised, keep the v0.1 `skill://.../SKILL.md` resource behavior. When the extension is present, replace fallback entries with richer manifest records by entry URI.

- [ ] **Step 6: Verify and commit**

```powershell
cargo test -p mcp-hub-fixture --test skills_extension
cargo test -p mcp-hub-core
git add crates/mcp-hub-core
git commit -m "feat(core): discover and validate skill manifests"
```

## Task 4: Walk Dynamic Skill Directories

**Files:**
- Modify: `crates/mcp-hub-core/src/server.rs`
- Modify: `crates/mcp-hub-core/src/skill_manifest.rs`
- Modify: `crates/mcp-hub-core/src/catalog.rs`
- Test: `crates/mcp-hub-fixture/tests/skills_extension.rs`

**Interfaces:**
- Consumes `resources/directory/read` with `{ "uri": DIRECTORY_URI, "cursor": OPTIONAL_CURSOR }`.
- Produces dynamic `SkillFileRecord` entries with relative paths and optional advertised digest/size.

- [ ] **Step 1: Add failing dynamic-tree assertions**

```rust
let live = snapshot.skills.iter().find(|skill| skill.name == "fixture-live").unwrap();
assert_eq!(live.files.len(), 3);
assert!(live.files.iter().any(|file| file.relative_path == "references/today.txt"));
```

- [ ] **Step 2: Implement breadth-first directory traversal**

Only enable traversal when capability JSON has `directoryRead == true`.

For each directory:

1. Page through `resources/directory/read`.
2. Require each URI to start with `"{directory}/"` and have no remaining slash.
3. Treat `mimeType == "inode/directory"` as another directory.
4. Add files with relative paths.
5. Deduplicate visited directories and file URIs.
6. Reject a directory escape, repeated cursor, non-adjacent URI, or more than 100,000 entries.

- [ ] **Step 3: Apply advertised dynamic integrity**

If a dynamic entry supplies digest or size, validate digest syntax and preserve both values for export-time verification. Do not invent integrity metadata if the server only supplied a URI.

- [ ] **Step 4: Verify and commit**

```powershell
cargo test -p mcp-hub-fixture --test skills_extension
cargo test -p mcp-hub-core
git add crates/mcp-hub-core
git commit -m "feat(core): traverse dynamic MCP skill directories"
```

## Task 5: Export Verified Files by Qualified and Pinned Selection

**Files:**
- Modify: `crates/mcp-hub-core/src/skills.rs`
- Modify: `crates/mcp-hub-core/src/catalog.rs`
- Modify: `crates/mcp-hubd/src/state.rs`
- Modify: `crates/mcp-hub-cli/src/command.rs`
- Modify: `crates/mcp-hub-cli/src/main.rs`
- Test: `crates/mcp-hub-core/tests/skill_export_integrity.rs`
- Test: `crates/mcp-hub-fixture/tests/skills_extension.rs`

**Interfaces:**
- Produces CLI `skills enable PROFILE SKILL [--server SERVER] [--pin SHA256]`.
- Produces CLI `skills disable PROFILE SKILL [--server SERVER]`.
- Export resolves each `SkillSelection`, reads every cataloged file URI, rechecks integrity, and passes expected digest/size into `SkillExporter`.

- [ ] **Step 1: Add a failing integrity test**

Build an export item with a deliberately incorrect `expected_sha256` and assert:

```rust
assert_eq!(error.code(), HubErrorCode::IntegrityMismatch);
assert!(!destination.path().join("beta/SKILL.md").exists());
```

- [ ] **Step 2: Replace resource-prefix guessing in daemon export**

Do not scan `resources_for_server` by prefix. Use `SkillRecord.files` directly:

1. Resolve selection through `skill_by_selection`.
2. Reject conflicts and pin mismatches before output.
3. Read each file URI from the active MCP session.
4. Compare bytes against whichever digest and size were advertised.
5. Pass verified items to `SkillExporter`.

- [ ] **Step 3: Implement Profile enable/disable**

Add:

```rust
pub fn disable(
    &self,
    profile: &str,
    selection: &SkillSelection,
) -> HubResult<SkillProfile>;
```

The CLI constructs selectors from positional skill plus optional Server and pin arguments. Profile JSON continues storing canonical strings.

- [ ] **Step 4: Add conflict and ambiguous-name tests**

Assert:

- Two Servers with the same skill name require `server:skill`.
- A pin matching `SKILL.md` exports successfully.
- A pin mismatch returns `InvalidArguments` or `SkillConflict` before any file is written.
- A conflicted manifest returns `SkillConflict`.

- [ ] **Step 5: Verify and commit**

```powershell
cargo test -p mcp-hub-core
cargo test -p mcp-hub-fixture --test skills_extension
cargo test -p mcp-hubd
cargo test -p mcp-hub-cli
git add crates
git commit -m "feat: export verified qualified and pinned skills"
```

## Task 6: Update the Experiment, Roadmap, and Development Log

**Files:**
- Modify: `scripts/smoke.ps1`
- Modify: `docs/experiment-results.md`
- Modify: `docs/后续开发计划.md`
- Modify: `docs/开发日志记录.md`
- Modify: `README.md`
- Modify: `tests/acceptance.md`

**Interfaces:**
- Adds experiment hypothesis H8 for full Skills discovery/export.

- [ ] **Step 1: Extend smoke coverage**

Use the fixture extension to:

1. Refresh two skills.
2. Search `--skills`.
3. Enable `fixture:fixture-demo` with its exact entry digest pin.
4. Export and verify `fixture-demo/SKILL.md` and `fixture-demo/references/guide.txt`.
5. Export the dynamic `fixture-live` skill and verify a nested reference file.

- [ ] **Step 2: Add H8 evidence**

H8 passes only when:

- Static manifest pagination succeeds.
- Dynamic directory pagination and nested traversal succeed.
- Tampered digest/size fails before output.
- Conflict manifests become unavailable.
- Selection ambiguity and digest pins behave as documented.
- Export removes stale managed files and preserves unrelated files.
- Existing unextended `skill://` fallback remains covered.

- [ ] **Step 3: Update documentation**

README must document selector syntax, pins, conflicts, static versus dynamic skills, and integrity semantics. Development log must record actual problems and fixes, not placeholders.

- [ ] **Step 4: Run final verification**

```powershell
cargo fmt --all -- --check
cargo test --workspace --all-targets --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo build --workspace --locked --release
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts\smoke.ps1
```

Expected: all original and new tests pass; smoke prints `MCP_HUB_EXPERIMENT_PASSED`; H8 is `pass`.

- [ ] **Step 5: Commit**

```powershell
git add scripts docs README.md tests
git commit -m "docs: close full MCP skills extension"
```
