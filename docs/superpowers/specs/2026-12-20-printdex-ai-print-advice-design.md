# Printdex AI print advice: design

Status: for Max's review (thread "Recommend print settings with AI", 2026-12-20). Issue #309.

## Intent

Max asked for "AI powered print settings recommendation & model adjustments". Printdex already knows a lot about a model: its shape, its size, whether it fits each printer, its material, and the user's own print log. Recipe autofill (#295) fills a recipe from a sliced file or a past success, but a freshly downloaded model has neither. An AI that is given what Printdex knows can suggest where to start, explain a failure, and point out shape problems before the first print, each suggestion with a reason the user can judge.

## Decided by Max (decision cards)

- **All three moments (2026-12-19):**
  1. *New model, no recipe yet:* suggest starting settings.
  2. *After a failed or partial print:* suggest what to change next time.
  3. *Before printing, check the model:* flag overhangs, small contact with the bed, tall and narrow parts, too big for the printer; suggest orientation, scale or splitting.
- **The user picks where the AI runs (2026-12-19):** Settings › AI takes a local Ollama model or a cloud API key. Off until set up. The model file itself is never sent.
- **Printdex measures, and pictures go along too (2026-12-20, "Both!"):** Printdex computes the facts locally and the AI turns them into suggestions. When the chosen AI model can read images, a few rendered views of the model are sent with the facts.

## Goals

1. **Suggest starting settings.** On a model with empty recipe settings, the recipe card shows **Suggest settings**. The result is a list of suggested fields (layer, nozzle, walls, infill, supports, supports where, adhesion, temps, orientation, material if unknown), each with a one-line reason, plus up to three notes. **Use suggestions** fills only the empty fields of the recipe and saves, the same way recipe autofill's "Use as recipe" does. Single fields can be ticked off before using.
2. **Explain a failure.** On a Failed or Partial attempt in the print log, **What should I change?** sends the attempt's settings, its notes, its photos when the AI reads images, and the model facts. The answer is a short diagnosis and a list of changed fields with reasons. **Try these next** saves them into the recipe (changed fields only, with the user's OK, since here the recipe is not empty), and opens Log a print prefilled with them when the user logs the next try.
3. **Check the model.** The model page gets a **Model check** panel (in the right-hand column of the split-stage layout, #297) listing findings by part: overhang share, bed contact, height-to-footprint ratio, fit per printer, thin-feature hint, suggested orientation (rotation from the file's own orientation), and, when it doesn't fit, a scale that would fit or the advice to split. **The local findings show without any AI set up.** With AI set up, **Explain** adds plain-language advice for each finding.
4. **Settings › AI.** Provider: Off (default) / Local (Ollama) / Claude (API key). Local: server URL (default `http://localhost:11434`), model picked from the server's installed models, "Test". Claude: API key (stored in the OS keychain like backup secrets), model (default `claude-opus-5-5`, editable), "Test". A switch **Send pictures of the model** (on by default when the model reads images). A **What gets sent** link that shows the exact request of the last call.

## Non-goals

- Changing model files: no rotating, scaling, cutting or hollowing meshes, no exported copies. Printdex never modifies model files; orientation, scale and splitting are advice that the user carries out in their slicer.
- Slicing, or writing slicer profiles (anti-goal for good).
- Running automatically: every AI call starts with a click. No background calls during scans, no batch "suggest for the whole library".
- Chat. Each moment is one request and one structured answer.
- Providers beyond Ollama and Claude in this version (an OpenAI-compatible provider can come later on the same trait).

## Anti-goals

- Sending model files, file paths, folder names or library names. Only the model's display name, measurements, the user's own settings and notes, and optional renders leave the machine.
- Overwriting anything the user typed without a click.
- Suggestions out of range: every suggested value passes `PrintSettings::validate` before it is shown; invalid fields are dropped silently.
- Slowing the app: AI calls run off the UI thread, are cancellable, and time out (local 120 s, cloud 60 s).

## Approaches

- **A. Printdex measures, AI advises (chosen with B, Max).** Engine computes facts (geometry, fit, material, the user's history), sends them as JSON with a fixed instruction, and asks for a JSON answer in a fixed schema. Grounded advice, works on small local models, answers can be validated.
- **B. AI also looks at pictures (chosen with A, Max).** Rendered views go along when the model reads images. Better at spotting odd shapes; needs a vision-capable model, and sends images of the model.
- C. Built-in rules for settings, AI only for free-text failure notes. Rejected: makes AI a small part of what Max asked for. The local *findings* of goal 3 are still rule-based so the check works offline.

## How it works

### Facts (engine, local, no AI)

New module `printdex-core/src/advice/`:

- `facts.rs`: per part, from the mesh already read for thumbnails (`printdex-mesh`): bounding size (existing measuring, #298), triangle area facing down past 45° as a share of total area (overhang share, measured for the file's orientation and for each of the six axis-aligned orientations), bed contact area for each orientation (area of faces within 0.2 mm of the lowest point and facing down), height ÷ smallest footprint side. Picks a **suggested orientation**: least overhang share, ties broken by most contact. Thin features: a rough hint from the smallest triangle-edge clusters is out of scope for v1 unless cheap; the builder may leave it out and say so.
- Results are cached per part fingerprint in a new table (`advice_facts`, migration), filled on demand when a model page opens, by the idle thumbnail worker if the existing measure job makes it nearly free (builder's call). Not synced, not in sidecars (derived data).
- `findings.rs`: pure rules turning facts into the goal 3 list (thresholds as constants, e.g. overhang share > 15 % → "needs supports in this orientation", contact < 5 % of footprint → "small contact: brim", height/footprint > 4 → "tall and narrow: brim, slow down", fit per printer from `fit.rs`; scale-to-fit = largest uniform scale so the sorted size fits the biggest printer's sorted volume).

### Context sent to the AI

One JSON object: moment, model display name, parts with facts and findings, material (recipe → latest print → inferred), the user's printers (model name, nozzle if known, build volume), the chosen filament if any, current recipe, and for moment 2 the attempt (settings, result, notes). Plus **the user's own history**: up to 5 of their successful attempts with the same material and the closest part size, as settings only, so suggestions lean on what works on their machine. Renders: up to 4 views (front, side, top, the suggested orientation) at 512 px, PNG, from `printdex-render` (CPU rasterizer is fine), only when the switch is on and the model reads images; attempt photos for moment 2 under the same rule, downscaled to 1024 px.

### Answer schema

```json
{ "summary": "string",
  "settings": [ { "field": "layer_mm", "value": "0.2", "reason": "string" } ],
  "notes": [ "string" ],
  "findings": [ { "part": "string", "advice": "string" } ] }
```

`field` is one of the recipe field names. Values are parsed into `PrintSettings` and validated; unknown fields and invalid values are dropped. Claude: structured outputs (`output_config.format` with this JSON schema). Ollama: `/api/chat` with `format` set to the same schema and `stream: false`; images as base64 in the message's `images`.

### Providers

- Trait `AdviceProvider` in core with `advise(Context) -> Result<Answer>` and `test()`, plus `reads_images()`.
- **Claude:** the official `anthropic` Rust crate (async, tokio; check its licence passes cargo-deny and its MSRV 1.94.1 against the workspace's 1.94). Default model `claude-opus-5-5`, adaptive thinking, effort `low` (short structured answers), `max_tokens` 16000, server-side refusal fallback (`fallbacks: "default"`). Key in the keychain via the existing secrets store, session fallback like backup.
- **Ollama:** plain HTTP with the `reqwest` client already in the tree. `GET /api/tags` lists models; `POST /api/show` tells whether a model has vision (capabilities). No API key.
- Errors map to plain messages: can't reach the server, key rejected, model not found, rate limited, refused, answer didn't fit the schema (retry once, then say so).

### App

- Recipe card (empty settings): **Suggest settings** next to the autofill preview. Suggestions render like the autofill preview with a "Suggested" label, per-field tick boxes, reason as secondary text, **Use suggestions**. Shown greyed with "Set up AI in Settings" when provider is Off.
- Print log row (Failed/Partial): **What should I change?** opens an inline panel with summary + changed fields, **Try these next**.
- Model check panel: local findings always; **Explain** when AI is set up. Suggested orientation as a small turntable icon + "Rotate 90° around X"; optional "Show" turns the 3D viewer to it (viewer only, file untouched).
- Busy state with Cancel; answers cached per model + moment + inputs hash until the inputs change, so reopening a page doesn't cost a new call.
- Strings follow existing tone; no "AI magic" wording. Every answer shows "Suggested by <model>" so the source is visible.

## Delivery

One PR per moment, into `dev`, in Max's order: (1) facts + Settings › AI + providers + Suggest settings, (2) failure advice, (3) model check panel with local findings and Explain. Sub-issues under one epic.

## Claude's calls (from the builder check)

- **Whole-model settings only.** Suggestions fill the recipe's shared settings, like recipe autofill. Advice for one part (orientation, "this part needs supports") goes in findings and notes, not in part overrides. The answer schema has no part key on `settings`.
- **What identifies the model and parts:** the model's display name and part file names (no folders, no paths, no library names) are sent, because a name like "Benchy" or "hinge_pin" helps the AI. Findings in the answer are keyed by those part names and matched back. A test checks that no path separator or library path reaches the request.
- **Suggest settings shows while any recipe setting is empty.** Fields already filled are sent as fixed inputs, and the AI is told to only suggest the empty ones.
- **Try these next:** per-field ticks like Suggest settings. The ticked values are saved into the recipe (replacing those fields, which is the user's click). There is no stored "pending" state: Log a print already prefills from the recipe.
- **Claude client:** use the official `anthropic` crate if it passes cargo-deny; raising the workspace MSRV from 1.94 to 1.94.1 is fine (patch level). If the crate fails cargo-deny, write a small client on `reqwest` instead, added directly with rustls.
- **AI settings stay on this device:** provider, URL, model and the pictures switch live in `settings.toml`, the key in the keychain. Nothing of it syncs. Cached answers and the last "What gets sent" request are kept in memory only, gone on restart.
- **Privacy wording:** `PRODUCT.md` still says "never uploads anything" (the promise Max dropped for backup on 2026-11-16). PR 1 updates it to say Printdex sends nothing unless you set up backup, sync or a cloud AI. Choosing Claude in Settings shows one line under the key field, "Measurements, settings, notes and pictures (if on) are sent to Anthropic when you press a Suggest or Explain button". Setting it up counts as consent; there is no extra dialog.

## Left to the builder

Exact thresholds, the render angles, where the facts are computed (on page open vs idle worker), the history-picking query, prompt wording, and the Ollama default model hint (e.g. a small vision model). No `unsafe`.

## Testing

- Core: facts on fixture meshes (cube, overhang bridge, tall pin) give the expected overhang share, contact and orientation; findings thresholds; answer parsing drops invalid fields; context never contains paths (test).
- Providers: Claude via the SDK's mock transport; Ollama against a tiny local HTTP stub.
- App: Use suggestions fills only empty fields; Off state; screenshots of each moment for the PRs.

## Addendum 2027-01-01: online services beyond Claude (#339)

- **Why:** a Claude API key is billed apart from a Claude subscription, and Anthropic [doesn't let third-party apps use a subscription](https://code.claude.com/docs/en/legal-and-compliance). Max wants choices that cost nothing extra.
- **Settings › AI** is now Off / On this computer / Online. Online lists Groq (default), OpenRouter, Google Gemini, Mistral, Claude and Other, each with what it costs and whether it may train on what is sent. One key per service in the keychain.
- **One client** (`advice/online.rs`) for all but Claude: the OpenAI chat API with a JSON schema, falling back to plain JSON when the model can't take one. Model and "reads pictures" come from the service's own list and are kept in `ai.toml`.
- **Other** takes any address, so a new free tier needs no new release. Its key is optional, and its address is only contacted on a press, never while typing.
- **Checked 2027-01-01:** [Mistral's free mode includes no API usage](https://docs.mistral.ai/admin/billing-usage/usage-limits) (HTTP 402), so Mistral is labelled as needing a plan or credits. [Google's terms](https://ai.google.dev/gemini-api/terms) ask for paid keys in apps offered in the EEA, UK and Switzerland. [Groq's agreement](https://console.groq.com/docs/legal/services-agreement) rules out training on inputs; its free limits (8,000 tokens a minute) cap a question at two pictures.
- No limits are quoted as numbers in the app, since they change often.

## Addendum 2027-01-02: Sign in with ChatGPT (#346)

- **Why:** OpenAI [lets open-source desktop apps](https://developers.openai.com/siwc/token-sharing-open-source) run requests on the user's own ChatGPT plan, so a subscriber pays nothing extra. Anthropic has no such route.
- **Sign-in** (`advice/chatgpt.rs`): the system browser, PKCE, and a one-time listener on 127.0.0.1 that ignores anything without the right `state`. The ID token's RS256 signature and claims are checked. First use registers this computer and gets its own client id.
- **Kept:** refresh token, client id, random computer id and email in the OS keychain; the one-hour access token only in memory. Nothing in `ai.toml` but the model.
- **Requests:** the Responses API, unstored and streamed, with the same schema and pictures; only a stream that says it completed counts.
- **Never** falls back to another way of paying. A temporary failure keeps the sign-in; only OpenAI's "this token is over" ends it. Signing out also revokes the session.
