// Wave 4F golden fixture: the exact `tools/list` descriptors T3 Code's MCP endpoint advertises,
// built from the repo's real toolkits with `advertisedJsonSchema` and the tool annotations the way
// `McpHttpServer.ts` builds them. Run from the repo root:
//   node rust/scripts/export-wave4f-goldens.ts
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { ROOT, fromServer, makeHeader, repoModule, wire, writeGolden } from "./golden-engine.ts";

const header = makeHeader("rust/scripts/export-wave4f-goldens.ts");
const Context = await fromServer("effect/Context");
const Option = await fromServer("effect/Option");
const { Tool } = await fromServer("effect/ai");
const { advertisedJsonSchema } = await repoModule("apps/server/src/mcp/advertisedJsonSchema.ts");

const toolkitDir = "apps/server/src/mcp/toolkits";
const sources: string[] = ["apps/server/src/mcp/advertisedJsonSchema.ts"];
const byName = new Map<string, unknown>();
for (const kit of NodeFS.readdirSync(NodePath.join(ROOT, toolkitDir)).sort()) {
  const file = `${toolkitDir}/${kit}/tools.ts`;
  if (!NodeFS.existsSync(NodePath.join(ROOT, file))) continue;
  sources.push(file);
  const module = await repoModule(file);
  for (const value of Object.values(module)) {
    const tools = (value as { tools?: Record<string, unknown> } | undefined)?.tools;
    if (tools === undefined || typeof tools !== "object") continue;
    for (const tool of Object.values(tools) as any[]) {
      if (byName.has(tool.name)) continue;
      const annotation = (key: unknown) => Context.getOption(tool.annotations, key);
      const title = Option.getOrUndefined(annotation(Tool.Title));
      byName.set(tool.name, {
        name: tool.name,
        ...(title === undefined ? {} : { title }),
        description: Tool.getDescription(tool),
        inputSchema: advertisedJsonSchema(tool),
        annotations: {
          ...(title === undefined ? {} : { title }),
          readOnlyHint: Context.get(tool.annotations, Tool.Readonly),
          destructiveHint: Context.get(tool.annotations, Tool.Destructive),
          idempotentHint: Context.get(tool.annotations, Tool.Idempotent),
          openWorldHint: Context.get(tool.annotations, Tool.OpenWorld),
        },
        toolkit: kit,
      });
    }
  }
}
const tools = [...byName.values()];
writeGolden("mcp/tools_list.json", { ...header(sources), count: tools.length, tools: wire(tools) });
