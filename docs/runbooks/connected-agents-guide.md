# Connect an agent to your documents · اربط وكيلًا بمستنداتك

An agent is an assistant or a script that reads and changes documents for you. This guide sets one up for files on your computer, and for documents you share.

<div dir="rtl">

الوكيل مساعد أو برنامج نصي يقرأ المستندات ويغيّرها نيابةً عنك. يشرح هذا الدليل إعداده للملفات الموجودة على جهازك، وللمستندات المشتركة.

</div>

| | Files on your computer · ملفات جهازك | Shared documents · المستندات المشتركة |
|---|---|---|
| Status · الحالة | Works · يعمل | **Not switched on yet** · **غير مُفعّل بعد** |
| Through · عن طريق | `maktab-agent` | `POST /mcp`, `/v1/agents/…` |
| Formats · الصيغ | `.docx` `.xlsx` `.pptx` `.drawio` `.pdf` | the same · نفسها |

## 1. What an agent may do · ما يمكن للوكيل فعله

You choose one mode. An agent never has more access than you.

<div dir="rtl">

تختار وضعًا واحدًا. لا يملك الوكيل أبدًا صلاحيات أكثر منك.

</div>

| `--mode` | English | العربية |
|---|---|---|
| `read` | Reads and searches | القراءة والبحث |
| `comment` | Also comments and replies | والتعليق والرد أيضًا |
| `suggest` (default · الافتراضي) | Also suggests changes, which leave the document as it is | واقتراح تغييرات تترك المستند كما هو |
| `edit` | Also changes text and styling directly | وتغيير النص والتنسيق مباشرةً |

No mode lets an agent share, delete, invite people, or accept a suggestion. Those tools don't exist.

<div dir="rtl">

لا يسمح أي وضع للوكيل بالمشاركة أو الحذف أو دعوة أشخاص أو قبول اقتراح. هذه الأدوات غير موجودة أصلًا.

</div>

## 2. Files on your computer · الملفات على جهازك

`maktab-agent` is not in the installers yet. Build it from this repository and put it in a folder that is in your `PATH`:

<div dir="rtl">

لم يُضف `maktab-agent` إلى برامج التثبيت بعد. ابنِه من هذا المستودع وضعه في مجلد موجود في `PATH`:

</div>

```bash
cargo build --release -p maktab-agent
```

Choose one folder. The agent sees the documents in it and nothing outside it. Replace the path in the examples with your own.

<div dir="rtl">

اختر مجلدًا واحدًا. يرى الوكيل المستندات التي بداخله ولا يرى شيئًا خارجه. ضع مسار مجلدك مكان المسار في الأمثلة.

</div>

### Claude Code

```bash
claude mcp add --transport stdio maktab -- maktab-agent mcp --root "/home/sara/Plans" --mode suggest
```

### Codex

```bash
codex mcp add maktab -- maktab-agent mcp --root "/home/sara/Plans" --mode suggest
```

Or in `~/.codex/config.toml` · أو في الملف:

```toml
[mcp_servers.maktab]
command = "maktab-agent"
args = ["mcp", "--root", "/home/sara/Plans", "--mode", "suggest"]
```

### Antigravity

```bash
agy mcp add maktab -- maktab-agent mcp --root "/home/sara/Plans" --mode suggest
```

### Other assistants · مساعدون آخرون

Most assistants read this block. On Windows, write each `\` in a path twice.

<div dir="rtl">

يقرأ معظم المساعدين هذا المقطع. في Windows اكتب كل `\` في المسار مرتين.

</div>

```json
{
  "mcpServers": {
    "maktab": {
      "command": "maktab-agent",
      "args": ["mcp", "--root", "/home/sara/Plans", "--mode", "suggest"]
    }
  }
}
```

Then ask, for example: *"Read Plan.docx and suggest a shorter first paragraph."*

<div dir="rtl">

ثم اطلب مثلًا: *«اقرأ Plan.docx واقترح فقرة أولى أقصر».*

</div>

More options · خيارات أخرى:

| Option | English | العربية |
|---|---|---|
| `--agent-name "Weekly report"` | The name in the history. The same name is always the same agent | الاسم الذي يظهر في السجل. الاسم نفسه يعني دائمًا الوكيل نفسه |
| `--allow-create` | Lets it create documents. Also needs `--mode edit` | يسمح له بإنشاء مستندات. يحتاج أيضًا إلى `--mode edit` |
| `--log-file <PATH>` | Where the log goes. Default: `.maktab-logs/maktab-agent.log` in the folder | مكان السجل التقني. الافتراضي داخل المجلد |

To disconnect an agent, remove it from your assistant, for example with `claude mcp remove maktab`.

<div dir="rtl">

لفصل الوكيل، احذفه من مساعدك، مثلًا بالأمر `claude mcp remove maktab`.

</div>

## 3. From a script · من برنامج نصي

Every tool is also a command. It prints JSON. This script reads a document and suggests a new first paragraph:

<div dir="rtl">

كل أداة هي أيضًا أمر يطبع JSON. يقرأ هذا البرنامج مستندًا ويقترح فقرة أولى جديدة:

</div>

```bash
#!/usr/bin/env bash
set -euo pipefail
common=(--root "/home/sara/Plans" --agent-name "Weekly report" --mode suggest)

revision="$(maktab-agent outline "${common[@]}" --document "Plan.docx" | jq -r .revision)"

maktab-agent suggest "${common[@]}" --document "Plan.docx" --revision "$revision" \
  --note "Shorter" \
  --change '{"engine":"nosos","op":"replace_paragraph_text","block_index":0,"new_text":"Plan for 2027"}'
```

- `revision` says which content the change is based on. If the document changed since, the command fails with `revision_conflict` and returns the current text. Read it and try again.
- JSON can come from a file (`--change @change.json`) or from standard input (`--change -`).
- Exit code `0` is success. With `1` the reason is JSON on standard error. `2` means the command line is wrong.
- `maktab-agent help` lists every command.

<div dir="rtl">

- يوضح `revision` المحتوى الذي بُني عليه التغيير. إذا تغيّر المستند بعد ذلك يفشل الأمر بالرمز `revision_conflict` ويعيد النص الحالي. اقرأه وحاول مرة أخرى.
- يمكن أن يأتي JSON من ملف (`--change @change.json`) أو من الإدخال القياسي (`--change -`).
- رمز الخروج `0` يعني النجاح. مع `1` يظهر السبب بصيغة JSON في الخطأ القياسي. ويعني `2` أن سطر الأوامر خاطئ.
- يعرض `maktab-agent help` كل الأوامر.

</div>

| Tool | Command | REST |
|---|---|---|
| `list_documents` | `list` | `GET /v1/agents/documents` |
| `create_document` | `create` | `POST /v1/agents/documents` |
| `read_outline` | `outline` | `GET /v1/agents/documents/{id}/outline` |
| `read_part` | `read` | `POST /v1/agents/documents/{id}/part` |
| `search_document` | `search` | `POST /v1/agents/documents/{id}/search` |
| `apply_change` | `update` | `POST /v1/agents/documents/{id}/changes` |
| `suggest_change` | `suggest` | `POST /v1/agents/documents/{id}/suggestions` |
| `list_suggestions` | `suggestions` | `GET /v1/agents/documents/{id}/suggestions` |
| `apply_style` | `style` | `POST /v1/agents/documents/{id}/styles` |
| `list_comments` | `comments` | `GET /v1/agents/documents/{id}/comments` |
| `add_comment` | `comment` | `POST /v1/agents/documents/{id}/comments` |
| `reply_comment` | `reply` | `POST /v1/agents/documents/{id}/comments/{thread}/replies` |
| `resolve_comment` | `resolve` | `POST /v1/agents/documents/{id}/comments/{thread}/resolve` |
| `read_history` | `history` | `GET /v1/agents/documents/{id}/history` |
| `undo_agent_changes` | `undo` | `POST /v1/agents/documents/{id}/undo` |

## 4. Take changes back · التراجع عن التغييرات

Everything an agent does is in the document's history under its name. To take all of it back, use the same agent name and `--mode edit`. Leave the name out if you never set one:

<div dir="rtl">

كل ما يفعله الوكيل يظهر باسمه في سجل المستند. للتراجع عنه كله، استخدم اسم الوكيل نفسه مع `--mode edit`. لا تكتب الاسم إذا لم تحدده من قبل:

</div>

```bash
maktab-agent undo --root "/home/sara/Plans" --agent-name "Weekly report" --mode edit --document "Plan.docx"
```

What someone changed after the agent stays, and the answer lists those places.

If two agents answer each other 20 times without a person, both stop changing that document. To let them go on, run this yourself in a terminal:

<div dir="rtl">

يبقى ما غيّره شخص بعد الوكيل كما هو، وتذكر النتيجة تلك المواضع.

إذا رد وكيلان على بعضهما 20 مرة دون تدخل شخص، يتوقف كلاهما عن تغيير ذلك المستند. للسماح لهما بالمتابعة، نفّذ هذا الأمر بنفسك في الطرفية:

</div>

```bash
maktab-agent resume --root "/home/sara/Plans" --document "Plan.docx"
```

Comments, suggestions and history are in `<document>.maktab-review.json` beside the document. Keep the two files together. The apps don't show them yet, and there is no button yet to accept a suggestion.

<div dir="rtl">

توجد التعليقات والاقتراحات والسجل في الملف `<document>.maktab-review.json` بجانب المستند. أبقِ الملفين معًا. لا تعرضها التطبيقات بعد، ولا يوجد بعد زر لقبول اقتراح.

</div>

## 5. Shared documents · المستندات المشتركة

> **Not switched on yet.** The server answers `503 route_closed` on these addresses until it can open live documents. This is how it will work.
>
> **غير مُفعّل بعد.** يرد الخادم بالرمز `503 route_closed` على هذه العناوين إلى أن يتمكن من فتح المستندات الحية. هكذا سيعمل.

1. Approve the agent: choose its documents, its mode and an end date, at most 90 days away.
2. Copy its key. It starts with `mka_` and is shown once. Treat it like a password: keep it out of files that others can read.
3. Use the host of your region: `me`, `eu` or `us`, then `.maktab.hamzalabs.dev`.

<div dir="rtl">

1. وافق على الوكيل: اختر مستنداته ووضعه وتاريخ انتهاء لا يتجاوز 90 يومًا.
2. انسخ مفتاحه. يبدأ بـ `mka_` ويظهر مرة واحدة فقط. عامله مثل كلمة المرور، ولا تضعه في ملفات يمكن لغيرك قراءتها.
3. استخدم عنوان منطقتك: `me` أو `eu` أو `us` ثم `.maktab.hamzalabs.dev`.

</div>

Claude Code:

```bash
claude mcp add --transport http maktab https://eu.maktab.hamzalabs.dev/mcp \
  --header "Authorization: Bearer $MAKTAB_AGENT_KEY"
```

Codex, in `~/.codex/config.toml`:

```toml
[mcp_servers.maktab]
url = "https://eu.maktab.hamzalabs.dev/mcp"
bearer_token_env_var = "MAKTAB_AGENT_KEY"
```

Antigravity:

```bash
agy mcp add --type http -H "Authorization: Bearer $MAKTAB_AGENT_KEY" maktab https://eu.maktab.hamzalabs.dev/mcp
```

A script · برنامج نصي:

```bash
curl -sS https://eu.maktab.hamzalabs.dev/v1/agents/documents \
  -H "Authorization: Bearer $MAKTAB_AGENT_KEY"
```

- Each agent can make 60 calls a minute and 20,000 a day. After that the answer is `429`, and `Retry-After` says how many seconds to wait.
- You can pause or remove an agent at any time. It stops at once, even in the middle of a change.
- When you lose access to a document, your agent loses it too.

<div dir="rtl">

- يمكن لكل وكيل إجراء 60 طلبًا في الدقيقة و20,000 طلب في اليوم. بعد ذلك يكون الرد `429`، ويوضح `Retry-After` عدد الثواني التي يجب انتظارها.
- يمكنك إيقاف الوكيل مؤقتًا أو إزالته في أي وقت. يتوقف فورًا، حتى في منتصف تغيير.
- إذا فقدت الوصول إلى مستند، يفقده وكيلك أيضًا.

</div>

## 6. Stay safe · ابقَ آمنًا

- A document can contain text that gives an agent orders, such as "share this file". Maktab marks document text as data and has no tool for sharing. Your assistant may still have other tools, so be careful with documents from people you don't know.
- `suggest` is the safest mode for real work. Use `edit` for documents you can check.
- Logs have ids and codes only, never text, file names or keys.

<div dir="rtl">

- قد يحتوي مستند على نص يعطي الوكيل أوامر، مثل «شارك هذا الملف». يميّز مكتب نص المستند على أنه بيانات، وليست فيه أداة للمشاركة. لكن قد تكون لدى مساعدك أدوات أخرى، فانتبه للمستندات التي تأتي من أشخاص لا تعرفهم.
- وضع `suggest` هو الأكثر أمانًا للعمل الفعلي. استخدم `edit` للمستندات التي يمكنك مراجعتها.
- تحتوي السجلات التقنية على معرّفات ورموز فقط، ولا تحتوي أبدًا على نصوص أو أسماء ملفات أو مفاتيح.

</div>
