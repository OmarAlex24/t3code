// Writes rust/golden/orchestration/message_search_text.json: the TS readableSearchText (the
// message search_text column) over hand-picked markdown links and assistant citations.
// Run from the repo root with Node 24: node rust/scripts/export-search-text-goldens.ts
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

const ROOT = NodePath.resolve(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)), "../..");
const repoModule = (relative: string) =>
  import(NodeURL.pathToFileURL(NodePath.join(ROOT, relative)).href);
const SearchIndex = await repoModule("apps/server/src/orchestration-v2/messageSearchIndex.ts");
const Citations = await repoModule("packages/shared/src/assistantCitations.ts");

const cite = (extra: Record<string, unknown> = {}) =>
  Citations.serializeAssistantCitation({
    version: 1,
    environmentId: "env-1",
    threadId: "thread a/b",
    messageId: "msg(1)",
    text: "Quoted *text* & more",
    start: 3,
    end: 22,
    prefix: "pre",
    suffix: "suf",
    ...extra,
  });
const inputs = [
  "plain text with no links",
  "Check [\\_\\_init\\_\\_.py](src/__init__.py) now",
  "See [docs](https://example.com) here",
  "Lead [a\\*b](x) mid [plain](y) tail [c\\~d](z) end",
  "![img\\_name](pic.png) caption",
  "[&#91;bracket&#93;](u)",
  "[outer [inner\\_x] label](u)",
  "[file\\_a.ts](<path with spaces/file_a.ts>)",
  '[file\\_a.ts](path/file_a.ts "Title here")',
  "[file\\_b.ts](path/(nested)/b.ts)",
  "[file\\_c](path\\)escaped)",
  "[label\\_x\nsplit](u)",
  "unclosed [a\\_b](no close",
  "émoji 🎉 before [\\_x](u) after ü",
  "back\\\\slash [a\\\\b](u)",
  "amp [a\\&b](u) and [no\\-escape](u)",
  `Look at ${cite()} please`,
  cite({ comment: "my comment" }),
  `two ${cite()} and ${cite({ text: "second" })} done`,
  "[Assistant quote](t3-citation://v1/a/b?text=x) invalid",
  "[Assistant quote](https://example.com) not citation",
  `${cite()} then [\\_\\_init\\_\\_.py](x)`,
  "",
];
const target = NodePath.join(ROOT, "rust/golden/orchestration/message_search_text.json");
NodeFS.writeFileSync(
  target,
  `${JSON.stringify(
    {
      generatedBy: "rust/scripts/export-search-text-goldens.ts",
      notes: [
        "expected is readableSearchText(input) from apps/server/src/orchestration-v2/messageSearchIndex.ts: the message's search_text, null when the readable text equals the input.",
      ],
      cases: inputs.map((input) => ({ input, expected: SearchIndex.readableSearchText(input) })),
    },
    null,
    2,
  )}\n`,
);
console.log(`wrote ${NodePath.relative(ROOT, target)}`);
