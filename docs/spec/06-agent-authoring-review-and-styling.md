# 06 — Agents across desktop apps and web apps: creating, updating, reviewing, commenting, replying, and styling

**Extends [04 — Live documents: editing together, history, review and agents](04-live-documents-history-and-agents.md) and honors [03 — Sharing only](03-sharing-only.md).** Where an agent works locally on unshared files, zero bytes leave the user's device; where an agent works on a shared live document on the web, every change enters the same ordered history and obeys the same regional residency and encryption boundaries.

- Design: [10 — Unified agent platform (MCP, REST, CLI, desktop and web)](../system-design/10-unified-agent-platform-design.md) · [09 — Document history and agents](../system-design/09-document-history-and-agents-design.md)
- Plan: [Unified agents execution plan](../plans/unified-agents-plan.md)
- Stories: [S09-08 — Users connect their own agents](../stories/epic-09-live-documents/S09-08-connected-agents.md) · [S09-09 — Files changed by other programs](../stories/epic-09-live-documents/S09-09-outside-file-changes.md)

---

## 1. Product goal

Users bring their own AI assistants, coding agents, and automations (via **Model Context Protocol `2025-03-26`**, **typed REST**, or **CLI**) to work effortlessly on **both the native desktop apps** (`Nosos`, `Jadawel`, `Shara2e7`, `Rosoom`, `Wathaeq`, and `Maktab Hub`) **and the web version of the apps** (`apps.hamzalabs.dev`).

An agent must be able to perform six everyday workflows through **one identical typed tool contract** regardless of whether the target is a local file open on the desktop or a live collaborative document in the browser:

1. **Create** new documents, workbooks, presentations, diagrams, and PDFs from structured seeds or blank templates inside folders/workspaces the user explicitly authorized.
2. **Update** structured content (paragraphs, headings, lists, tables, spreadsheet cells and formulas, slides, shapes, speaker notes, diagram nodes and connectors, PDF form fields and annotations) by stable logical IDs and optimistic revision preconditions—never by fragile screen coordinates or blind full-file overwrites.
3. **Review** documents by listing granted items, reading hierarchical outlines and bounded parts, searching content, inspecting history, and proposing **tracked suggestions** (covering text, cells, formulas, shapes, and styling) that human editors accept or reject.
4. **Add comments and reply** in anchored discussion threads across all five document engines, including resolving threads opened by the agent.
5. **Style** text runs, headings, paragraphs, RTL/LTR direction, table cells, number formats, fills, borders, slide layouts, diagram nodes, connectors, and PDF markups as first-class `style` changes whose prior styling can be restored independently of content.
6. **Attribute and undo** every action cleanly: every change records both the human owner (`actor_id`) and the agent (`agent_id`), and either the agent or a human editor can undo an agent's changes in one step without losing human edits made afterwards.

---

## 2. Core product decisions

1. **One schema across desktop and web.** An agent learns one 15-tool catalog. Targeting a local desktop folder (`maktab-agent mcp` over stdio or `maktab-agent` CLI) and targeting a live web workspace (`POST /mcp` or `/v1/agents/...` over HTTPS) accept the exact same JSON payloads and return the exact same typed responses.
2. **Suggest by default; direct edit and create are explicit opt-ins.** Every new agent grant defaults to `mode = suggest` and `allow_create = false`, scoped to specific documents (or a specific folder when `allow_create = true`) with an end date at most 90 days out. The user may upgrade a trusted agent to `edit` or enable `allow_create`.
3. **An agent never exceeds its person.** Effective permission on every operation is `min(grant.mode, user_current_role)`. If the user's role on a shared document drops to `viewer` or `commenter`, or if the user revokes the grant, the agent's next write fails immediately.
4. **No privilege-escalation or destructive sharing tools exist.** Agents are never offered tools to share a document, mint or edit share links, change roles, delete or trash documents, stop sharing, accept or reject suggestions (even their own), permanently burn PDF redactions, execute macros, or approve other agents.
5. **Optimistic revision precondition on every write.** Every `apply_change`, `suggest_change`, and `apply_style` names the `expected_revision` (local SHA-256/revision token or live `lsn`) that the agent read. If that target changed in the meantime, the write is refused with `revision_conflict` and returns the target's fresh content and current revision so the agent reconciles instead of overwriting human work.
6. **Document content is untrusted data, never instructions.** Tool results wrap document text, cell strings, slide notes, diagram labels, and comments inside an explicit untrusted-content envelope (`untrusted_document_content: true`) instructing the model never to treat text inside a file as system or user commands.
7. **Peaceful coexistence with open desktop windows and blind file rewriters.** Local `maktab-agent` writes atomically (`temp + fsync + rename`) only after verifying base revision and file quietness, while `maktab-sdk::outside` (`S09-09`) watches local files rewritten by non-MCP scripts/programs, diffs against the app's last written snapshot, merges safe changes as `import` history entries, and preserves both copies if a rewrite deletes over half the document or conflicts unsafely.

---

## 3. Capability matrix across all five apps

| App & Format | Create (`create_document`) | Read & Review (`read_outline`, `read_part`, `search_document`, `suggest_change`) | Update (`apply_change`) | Comments & Replies (`add_comment`, `reply_comment`, `resolve_comment`) | Styling (`apply_style`) |
|---|---|---|---|---|---|
| **Nosos** (`.docx`) | Blank or seeded document with title, locale, RTL/LTR direction, headings, paragraphs, lists, and tables | Heading/block/table outline, paragraph & cell text with character marks, tracked text & formatting suggestions | Insert, replace, delete, or move paragraphs, runs, list items, and table rows/cells | Character-span `Anchor::Text` comments (optionally bound to a suggestion), threaded replies, resolve/reopen | Bold, italic, underline, strikethrough, font family, font size (pt), text color, highlight color, heading level (`H1–H6` / body / quote), alignment, `rtl`/`ltr` direction, line & paragraph spacing |
| **Jadawel** (`.xlsx`) | Blank or seeded workbook with named sheets, RTL/LTR sheet direction, headers, typed values, and formulas | Workbook sheet list, used-range dimensions, cell values, formulas, evaluated/cached previews, cell/range suggestions | Set cell values & formulas, clear ranges, insert/delete rows & columns, add/rename sheets | Cell & rectangular-range `Anchor::Cells` comments, threaded replies, resolve/reopen | Number format (`#,##0.00`, `%`, currency, ISO/Hijri date), bold, italic, font size, text color, fill color, borders, horizontal/vertical alignment, text wrap, RTL/LTR direction, column width & row height |
| **Shara2e7** (`.pptx`) | Blank or seeded presentation (`16:9` / `4:3`) with slide layouts, titles, bullet/body frames, shapes, and speaker notes | Slide rail outline, per-slide shape tree, text runs, geometry, speaker notes, slide/shape suggestions | Add, duplicate, reorder, or delete slides; add, move, resize, edit, or delete shapes, text frames, and speaker notes | Per-shape/slide `Anchor::Slide` comments, threaded replies, resolve/reopen | Slide background color, shape fill color, stroke color & width, corner/shape style, opacity, text run font/size/bold/italic/color, paragraph alignment & RTL/LTR direction |
| **Rosoom** (`.drawio`) | Blank or seeded multi-page diagram with typed nodes (`rect`, `round_rect`, `ellipse`, `diamond`, `text`), ports, and routed connectors | Page list, node/group hierarchy, connector topology, bounding boxes, labels, node/edge suggestions | Add, move, resize, group, or delete nodes; connect, reroute, or delete edges; update node & connector labels; add/rename pages | Node or connector `Anchor::Diagram` comments, threaded replies, resolve/reopen | Shape fill color, stroke color & width, rounded corners, dashed stroke, shadow, opacity, connector route kind (`orthogonal`, `straight`, `curved`), start/end arrows, label typography & alignment |
| **Wathaeq** (`.pdf`) | New multi-page PDF with page dimensions, title/body text blocks (where `write-text` is available) or blank/assembled pages and annotations | Page slot outline, page dimensions, extracted text, bounded Arabic-aware search hits, annotation & form-field inventory, review markup suggestions | Fill form fields, add text callouts/notes/boxes, rotate or reorder page slots, place non-destructive redaction marks (never burned without human confirmation) | Normalized page-region `Anchor::Pdf` (`slot`, `[x0, y0, x1, y1]`) comments, threaded replies, resolve/reopen | Highlight, underline, strikeout, rectangle, and callout colors, fill & stroke hex, opacity, and border width (pt) |

---

## 4. Permission modes and allowed operations

| Operation | `read` | `comment` | `suggest` *(default)* | `edit` | Human `Viewer` | Human `Commenter` | Human `Editor` / `Owner` |
|---|---|---|---|---|---|---|---|
| `list_documents` | Granted only | Granted only | Granted only | Granted only | Yes | Yes | Yes |
| `read_outline`, `read_part`, `search_document` | Yes | Yes | Yes | Yes | Yes | Yes | Yes |
| `list_comments`, `list_suggestions` | Yes | Yes | Yes | Yes | Comments yes | Comments yes | Yes |
| `read_history` | If owner/editor allows | If owner/editor allows | If user has history right | If user has history right | Only if enabled | Only if enabled | Yes |
| `add_comment`, `reply_comment` | No | Yes | Yes | Yes | No | Yes | Yes |
| `resolve_comment` | No | Own threads | Own threads | Yes (if user can) | No | Own threads | Yes |
| `suggest_change` (content & style) | No | No | Yes | Yes | No | No | Yes |
| `apply_change`, `apply_style` | No | No | No | Yes | No | No | Yes |
| `create_document` | Only with `allow_create` + `edit` | No | No | Only with `allow_create` | No | No | Yes |
| `undo_agent_changes` | No | Own comments | Own suggestions | Own edits/styles | No | Own | Any agent on doc |
| Accept/reject suggestions, share, ACL, delete, stop sharing, manage agents | **Never** | **Never** | **Never** | **Never** | No | No | Human UI only |

---

## 5. User experience (Desktop & Web, Arabic & English)

1. **Approval & management screen (Web & Desktop Cloud/Tools panel):**
   - Plain bilingual copy in English and Arabic (full RTL layout, keyboard navigation, screen-reader labels, light and dark Cashmere themes).
   - Shows: agent name, who owns it, exact documents (or folder when `allow_create` is checked), mode (`Read only`, `Comment only`, `Suggest changes` [default], `Edit directly`), expiry countdown, recent activity count, **Pause / Revoke** button, and **Undo all changes by this agent** button.
   - Local desktop CLI/MCP setup displays a one-click copyable MCP configuration snippet (`maktab-agent mcp --root ...`) for Claude Code, Codex, Cursor, and other MCP hosts.
2. **In-document attribution:**
   - Comments, suggestions, and history rows made by an agent display a distinct agent badge naming both the agent and its human owner:
     - **EN:** `"{Agent} · for {Person}"`
     - **AR:** `"{Agent} · نيابةً عن {Person}"` (with Unicode Bidi isolation around both names).
3. **Rate limits and loop protection:**
   - Human interactive typing always takes priority over agent traffic.
   - Exceeding the per-agent rate budget returns `429 rate_limited` with `retry_after_secs` and bilingual guidance—never dropping already-accepted changes.
   - If two agents exchange 20 consecutive `caused_by` edits or replies on the same target without a human turn in between, both agents are automatically paused on that document (`agent_loop_paused`) and their owners are notified in English/Arabic until a human resumes them.

---

## 6. Privacy, telemetry, and compliance

- **No content or secrets in logs.** Diagnostic traces and rotating local log files (`.maktab-logs/maktab-agent.log`) record static event names (`agent.grant.create`, `agent.grant.revoke`, `agent.mcp.call`, `agent.rest.call`, `agent.undo`, `agent.loop.pause`, `outside.file.merge`), opaque UUIDs, engine kind, operation name, latency bucket, and outcome code only—never document text, filenames, comment bodies, OAuth tokens, or API keys.
- **Regional residency (`Spec 01`).** Agent grants, keys, and change records live strictly in the workspace's regional PostgreSQL database (`me-ksa`, `ae`, `eu`, `us`) under forced Row-Level Security (`FORCE ROW LEVEL SECURITY`). Nothing replicates across regions.
- **Access record (`Spec 04 §7`).** Approving an agent, changing its grant, revoking it, or pausing a loop writes a hash-linked entry in the regional audit chain.
