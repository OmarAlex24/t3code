// Deterministic Effect Schema AST -> Rust contract generator.
// Run from the repo root: node rust/scripts/codegen-contracts.ts
import * as NodeCrypto from "node:crypto";
import { execFileSync } from "node:child_process";
import * as NodeFS from "node:fs";
import * as NodePath from "node:path";
import { register as registerModuleLoader } from "node:module";

import {
  ROOT,
  GOLDEN,
  repoModule,
  fromServer,
  Effect,
  Schema,
  Arbitrary,
  type Json,
  makeHeader,
  wire,
  wellFormed,
} from "./golden-engine.ts";

const header = makeHeader("rust/scripts/codegen-contracts.ts");
const GENERATED_RUST = NodePath.join(ROOT, "rust/crates/t3-contracts-generated/src/generated");
const GENERATED_TEST = NodePath.join(
  ROOT,
  "rust/crates/t3-contracts-generated/tests/generated_schemas_golden.rs",
);
const GOLDEN_RELATIVE = "contracts/generated_schemas.json";
const CONTRACTS_SOURCE = "packages/contracts/src";
const SNAPSHOT_URL = "https://t3code.everdoc.dev/stable/snapshot.json";

const snapshotArg = process.argv.find((arg) => arg.startsWith("--snapshot="));
const snapshotSource = snapshotArg?.slice("--snapshot=".length) ?? SNAPSHOT_URL;
const snapshot = /^https?:/.test(snapshotSource)
  ? await (await fetch(snapshotSource, { signal: AbortSignal.timeout(30_000) })).json()
  : JSON.parse(NodeFS.readFileSync(snapshotSource, "utf8"));

const everdoc = new Map();
const schemaExportNames = new Map();
for (const entity of snapshot.entities) {
  if (entity.kind === "schema") {
    everdoc.set(`${entity.name}\0${entity.source.path}`, entity);
    if (typeof entity.source?.path === "string" && typeof entity.source?.symbol === "string") {
      const names = schemaExportNames.get(entity.source.path) ?? new Set();
      names.add(entity.source.symbol);
      schemaExportNames.set(entity.source.path, names);
    }
  }
}

// The loader only models module-resolution and host-platform edges. Schema declarations themselves
// are still evaluated from repository source; internal top-level schemas are exported by a source
// transform so module namespaces can expose the real objects.
// The map travels as loader `data`, so concurrent runs never share a file.
registerModuleLoader("./codegen-loader.mjs", import.meta.url, {
  data: {
    schemaExportMap: Object.fromEntries(
      [...schemaExportNames.entries()].map(([source, names]) => [source, [...names].sort()]),
    ),
  },
});

// Browser and React Native modules often touch host globals at module scope. These no-op globals
// are process hosts only; they never participate in schema validation or generated output.
globalThis.__T3_CODEGEN_IMPORT_META_ENV__ ??= { MODE: "production", DEV: false, PROD: true };
globalThis.window ??= globalThis;
globalThis.self ??= globalThis;
globalThis.navigator ??= { userAgent: "t3-codegen" };
globalThis.localStorage ??= {
  getItem: () => null,
  setItem: () => undefined,
  removeItem: () => undefined,
  clear: () => undefined,
};
globalThis.addEventListener ??= () => undefined;
globalThis.removeEventListener ??= () => undefined;
globalThis.postMessage ??= () => undefined;
globalThis.close ??= () => undefined;
globalThis.requestAnimationFrame ??= (callback) => setTimeout(callback, 0);
globalThis.cancelAnimationFrame ??= (id) => clearTimeout(id);
globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};
const emptyClassList = { add: () => undefined, remove: () => undefined, toggle: () => undefined, contains: () => false };
const emptyStyle = () => ({ setProperty: () => undefined, removeProperty: () => undefined, getPropertyValue: () => "" });
globalThis.document ??= {
  documentElement: { dataset: {}, style: emptyStyle(), classList: emptyClassList },
  body: { dataset: {}, style: emptyStyle(), classList: emptyClassList, appendChild: () => undefined, prepend: () => undefined },
  createElement: () => ({ style: emptyStyle(), dataset: {}, classList: emptyClassList, setAttribute: () => undefined, appendChild: () => undefined }),
  createElementNS: () => ({ style: emptyStyle(), dataset: {}, classList: emptyClassList, setAttribute: () => undefined, appendChild: () => undefined }),
  getElementById: () => null,
  querySelector: () => null,
  addEventListener: () => undefined,
  removeEventListener: () => undefined,
};

const base = await repoModule(`${CONTRACTS_SOURCE}/baseSchemas.ts`);

const trimTransformation = base.TrimmedString.ast.encoding?.[0]?.transformation;
const cliArgsTransformation = base.CliArgsString.ast.encoding?.[0]?.transformation;
const gitRefTransformation = base.GitRefName.ast.encoding?.[0]?.transformation;
const knownTransformations = new Map(
  [
    [trimTransformation, "trim"],
    [cliArgsTransformation, "cliArgs"],
    [gitRefTransformation, "gitRef"],
  ].filter(([transformation]) => transformation !== undefined),
);
const specialTransformations = new Map();

const nonBlankCheck = base.TrimmedNonEmptyString.ast.checks?.[0];
const gitRefNonBlankCheck = base.GitRefName.ast.checks?.at(-1);
const knownChecks = new Map(
  [
    [nonBlankCheck, "jsNonBlank"],
    [gitRefNonBlankCheck, "gitRefNonBlank"],
  ].filter(([check]) => check !== undefined),
);

const Option = await fromServer("effect/Option");
const SchemaIssue = await fromServer("effect/SchemaIssue");

const ENTITY_ID_NAMES = new Set([
  "ThreadId",
  "ProjectId",
  "EnvironmentId",
  "CommandId",
  "EventId",
  "MessageId",
  "TurnId",
  "RunId",
  "RunAttemptId",
  "NodeId",
  "GuestShareId",
  "GuestMessageId",
  "AuthSessionId",
  "ProviderItemId",
  "ProviderSessionId",
  "ProviderThreadId",
  "ProviderTurnId",
  "TurnItemId",
  "RuntimeRequestId",
  "ScheduledTaskId",
  "SecretRef",
  "ApprovalRequestId",
  "CheckpointRef",
  "CheckpointId",
  "CheckpointScopeId",
  "ContextHandoffId",
  "ContextTransferId",
  "RawEventId",
  "PlanId",
]);

const RUST_KEYWORDS = new Set([
  "as",
  "break",
  "const",
  "continue",
  "crate",
  "else",
  "enum",
  "extern",
  "false",
  "fn",
  "for",
  "if",
  "impl",
  "in",
  "let",
  "loop",
  "match",
  "mod",
  "move",
  "mut",
  "pub",
  "ref",
  "return",
  "self",
  "static",
  "struct",
  "super",
  "trait",
  "true",
  "type",
  "unsafe",
  "use",
  "where",
  "while",
  "async",
  "await",
  "dyn",
  "abstract",
  "become",
  "box",
  "do",
  "final",
  "macro",
  "override",
  "priv",
  "typeof",
  "unsized",
  "virtual",
  "yield",
  "try",
]);

const sourcePathSet = new Set();
for (const entity of snapshot.entities) {
  if (entity.kind !== "schema" || typeof entity.source?.path !== "string") continue;
  const source = entity.source.path;
  const scannedSource =
    source.startsWith("packages/") ||
    source.startsWith("apps/server/src/") ||
    source.startsWith("apps/web/src/") ||
    source.startsWith("apps/desktop/src/") ||
    source.startsWith("apps/mobile/src/") ||
    source.startsWith("apps/mobile-nitro/src/") ||
    source.startsWith("infra/relay/src/") ||
    source.startsWith("infra/task-cache/src/") ||
    source.startsWith("apps/server/scripts/") ||
    source.startsWith("apps/server/schema/") ||
    source.startsWith("scripts/") ||
    source.startsWith("evals/");
  if (!scannedSource) continue;
  if (!/\.(ts|tsx)$/.test(source) || source.endsWith(".test.ts") || source.endsWith(".test.tsx"))
    continue;
  if (!NodeFS.existsSync(NodePath.join(ROOT, source))) continue;
  sourcePathSet.add(source);
}

function moduleNameForSource(source) {
  if (source.startsWith(`${CONTRACTS_SOURCE}/`)) {
    const file = source.slice(`${CONTRACTS_SOURCE}/`.length).replace(/\.tsx?$/, "");
    return rustModuleName(file);
  }
  return rustModuleName(
    source
      .replace(/\.tsx?$/, "")
      .replaceAll("/", "_")
      .replace(/[^A-Za-z0-9_]/g, "_")
      .replace(/_{2,}/g, "_")
      .replace(/^_|_$/g, ""),
  );
}

const sourceFiles = [...sourcePathSet].sort();
const entries = [];
const importFailures = [];
for (const source of sourceFiles) {
  const file = NodePath.basename(source);
  let module;
  try {
    module = await repoModule(source);
  } catch (error) {
    importFailures.push({ source, error: String(error?.message ?? error).slice(0, 300) });
    continue;
  }
  for (const [name, schema] of Object.entries(module)) {
    if (!Schema.isSchema(schema)) continue;
    const key = `${source}#${name}`;
    entries.push({
      name,
      source,
      file,
      moduleName: moduleNameForSource(source),
      key,
      schema,
      ast: schema.ast,
      matched: everdoc.has(`${name}\0${source}`),
    });
  }
}
entries.sort((a, b) => a.key.localeCompare(b.key));

function registerCustomCheck(source, name, kind, checkIndex = -1) {
  const entry = entries.find((candidate) => candidate.source === source && candidate.name === name);
  const checks = entry?.ast?.checks ?? [];
  const check = checkIndex < 0 ? checks.at(checkIndex) : checks[checkIndex];
  if (check) knownChecks.set(check, kind);
}

// These registrations use object identity from the evaluated repository schemas. They do not
// pattern-match arbitrary user code; every kind has a Rust implementation below.
registerCustomCheck(
  "packages/contracts/src/orchestratorMcp.ts",
  "OrchestratorMcpClientRequestId",
  "pairedSurrogates",
);
registerCustomCheck(
  "packages/contracts/src/threadMetadataMcp.ts",
  "ThreadMetadataClientRequestId",
  "pairedSurrogates",
);
registerCustomCheck(
  "packages/contracts/src/orchestratorMcp.ts",
  "PastedSecretValue",
  "nonEmptyString",
);
registerCustomCheck(
  "packages/contracts/src/device.ts",
  "ConfiguredDeviceHostId",
  "reservedLocalHostId",
);
for (const name of ["SshDeviceHostConfigs", "EasDeviceHostConfigs", "SimlockDeviceHostConfigs"]) {
  registerCustomCheck("packages/contracts/src/device.ts", name, "uniqueArrayId");
}
registerCustomCheck("packages/contracts/src/device.ts", "EasDeviceHostConfig", "easIdleBelowSession");
registerCustomCheck("packages/contracts/src/settings.ts", "SnapShotKeyChord", "snapshotModifier");
registerCustomCheck(
  "packages/contracts/src/orchestratorMcp.ts",
  "RequestSecretFields",
  "uniqueArrayName",
);
registerCustomCheck("packages/contracts/src/preview.ts", "PreviewViewportSize", "previewViewportArea");

function registerSpecialTransformation(source, name, kind, select) {
  const entry = entries.find((candidate) => candidate.source === source && candidate.name === name);
  const transformation = select?.(entry?.ast);
  if (transformation) specialTransformations.set(transformation, kind);
}

// ModelSelection is imported by many contract objects but is not itself an everdoc entity.
// Register the real schema object directly so nested uses still use the exact compatibility transform.
{
  const module = await repoModule("packages/contracts/src/modelSelection.ts");
  const transformation = module.ModelSelection?.ast?.encoding?.[0]?.transformation;
  if (transformation) specialTransformations.set(transformation, "modelSelection");
}
registerSpecialTransformation(
  "packages/contracts/src/model.ts",
  "ProviderOptionSelections",
  "legacyProviderOptionSelections",
  (ast) =>
    (ast?.types ?? []).find((member) =>
      String(member?.encoding?.[0]?.transformation?.decode?.transform ?? "").includes(
        "coerceLegacyOptionsObjectToArray",
      ),
    )?.encoding?.[0]?.transformation,
);
registerSpecialTransformation(
  "packages/contracts/src/providerInstance.ts",
  "ProviderInstanceEnvironmentVariable",
  "providerInstanceEnvironmentVariable",
  (ast) => ast?.encoding?.[0]?.transformation,
);

// ConfiguredDeviceHostId is intentionally private; register the exact check object through its
// exported host schemas rather than matching source text.
for (const hostName of ["SshDeviceHostConfig", "EasDeviceHostConfig", "SimlockDeviceHostConfig"]) {
  const entry = entries.find(
    (candidate) => candidate.source === "packages/contracts/src/device.ts" && candidate.name === hostName,
  );
  const idChecks = entry?.ast?.propertySignatures?.find((property) => property.name === "id")?.type
    ?.checks;
  const reserved = (idChecks ?? []).find((check) => !check?.annotations?.representation?.id && !check?.annotations?.expected);
  if (reserved) knownChecks.set(reserved, "reservedLocalHostId");
}

{
  const entry = entries.find(
    (candidate) => candidate.source === "packages/contracts/src/agentTools.ts" && candidate.name === "McpServerName",
  );
  const reserved = (entry?.ast?.checks ?? []).find(
    (check) => !check?.annotations?.representation?.id && !check?.annotations?.expected,
  );
  if (reserved) knownChecks.set(reserved, "reservedMcpServerName");
}

const groups = new Map();
for (const entry of entries) {
  const group = groups.get(entry.ast) ?? [];
  group.push(entry);
  groups.set(entry.ast, group);
}
const canonicalByAst = new Map();
const canonicalOf = new Map();
for (const [ast, group] of groups) {
  const sorted = [...group].sort((a, b) => a.key.localeCompare(b.key));
  const canonical = sorted.find((entry) => entry.matched) ?? sorted[0];
  canonicalByAst.set(ast, canonical);
  for (const entry of sorted) canonicalOf.set(entry, canonical);
}

const manualTypes = new Map();
const manualSamples = new Map();
const manualExportTypes = new Map();
const manualExportKey = (name) => `packages/contracts/src/baseSchemas.ts#${name}`;
const setManual = (name, schema, rustType, sample, { aliasOnly = false } = {}) => {
  manualExportTypes.set(manualExportKey(name), rustType);
  if (!aliasOnly) {
    manualTypes.set(schema.ast, rustType);
    manualSamples.set(schema.ast, sample);
  }
};
setManual("TrimmedString", base.TrimmedString, "t3_contracts::base::TrimmedString", "abc");
setManual(
  "TrimmedNonEmptyString",
  base.TrimmedNonEmptyString,
  "t3_contracts::base::TrimmedNonEmptyString",
  "abc",
);
setManual("NonBlankString", base.NonBlankString, "t3_contracts::base::NonBlankString", "abc");
setManual("CliArgsString", base.CliArgsString, "t3_contracts::base::CliArgsString", "abc");
setManual("GitRefName", base.GitRefName, "t3_contracts::base::GitRefName", "refs/heads/main");
setManual(
  "IsoDateTime",
  base.IsoDateTime,
  "t3_contracts::base::IsoDateTime",
  "2026-01-02T03:04:05.678Z",
  { aliasOnly: true },
);
setManual("NonNegativeInt", base.NonNegativeInt, "t3_contracts::base::NonNegativeInt", 1);
setManual("PositiveInt", base.PositiveInt, "t3_contracts::base::PositiveInt", 1);
setManual("PortSchema", base.PortSchema, "t3_contracts::base::Port", 8080);
setManual("RpcClientId", base.RpcClientId, "t3_contracts::base::RpcClientId", 1, {
  aliasOnly: true,
});
for (const name of ENTITY_ID_NAMES) {
  if (base[name]) {
    setManual(name, base[name], `t3_contracts::ids::${name}`, `${name.toLowerCase()}-1`, {
      aliasOnly: true,
    });
  }
}

for (const name of [
  "DpopFailureReason",
  "ClientSurface",
  "ClientOs",
  "ClientDeviceType",
  "ClientWebDeployment",
  "ClientConnectionMethod",
]) {
  if (base[name]) {
    const literal = base[name].ast.types?.[0]?.literal;
    setManual(name, base[name], `t3_contracts::base::${name}`, literal);
  }
}
manualTypes.set(Schema.DateTimeUtc.ast, "t3_contracts::datetime::DateTimeUtc");
manualSamples.set(Schema.DateTimeUtc.ast, "2026-01-02T03:04:05.678Z");
manualTypes.set(Schema.Json.ast, "serde_json::Value");
manualSamples.set(Schema.Json.ast, { key: "value" });

function rustModuleName(source) {
  return rustIdent(source.replace(/([a-z0-9])([A-Z])/g, "$1_$2").toLowerCase(), "module");
}

function rustIdent(raw, fallback) {
  let out = raw.replace(/[^A-Za-z0-9_]/g, "_");
  if (!/^[A-Za-z_]/.test(out)) out = `_${out}`;
  if (out === "_" || out.length === 0) out = fallback;
  if (RUST_KEYWORDS.has(out)) out = `r#${out}`;
  return out;
}

function rustTypeIdent(raw, fallback) {
  const cleaned = raw.replace(/[^A-Za-z0-9]/g, " ");
  let out = cleaned
    .split(/\s+/)
    .filter(Boolean)
    .map((part) => part[0].toUpperCase() + part.slice(1))
    .join("");
  if (!out) out = fallback;
  if (!/^[A-Za-z]/.test(out)) out = `T${out}`;
  if (out === "Self") out = "SelfValue";
  if (RUST_KEYWORDS.has(out)) out = `${out}Type`;
  return out;
}

function rustFieldIdent(raw) {
  const snake = raw
    .replace(/([a-z0-9])([A-Z])/g, "$1_$2")
    .replace(/[^A-Za-z0-9]/g, "_")
    .replace(/_{2,}/g, "_")
    .replace(/^_|_$/g, "")
    .toLowerCase();
  return rustIdent(snake || "field", "field");
}

function rustString(value) {
  let out = '"';
  for (const char of value) {
    const code = char.codePointAt(0);
    if (char === '"') out += '\\"';
    else if (char === "\\") out += "\\\\";
    else if (char === "\n") out += "\\n";
    else if (char === "\r") out += "\\r";
    else if (char === "\t") out += "\\t";
    else if (code < 0x20 || code === 0x7f) out += `\\u{${code.toString(16)}}`;
    else out += char;
  }
  return `${out}"`;
}

function rustJsonLiteral(value) {
  if (typeof value === "string") return rustString(value);
  if (typeof value === "boolean") return String(value);
  if (typeof value === "number") {
    if (!Number.isFinite(value) || Object.is(value, -0))
      throw new Error("unsupported number literal");
    return String(value);
  }
  throw new Error(`unsupported literal kind ${typeof value}`);
}

function shortHash(text) {
  return NodeCrypto.createHash("sha256").update(text).digest("hex").slice(0, 8);
}

function variantName(literal, used) {
  const baseName = rustTypeIdent(String(literal), `Value${shortHash(String(literal))}`);
  if (!used.has(baseName)) {
    used.add(baseName);
    return baseName;
  }
  const withHash = `${baseName}${shortHash(String(literal))}`;
  used.add(withHash);
  return withHash;
}

const STRING_PATTERN_INCOMPATIBLE = [/\(\?!/, /\(\?=/, /\(\?</, /\\[1-9]/];

function parseLeadingNegativeLookahead(source) {
  if (!source.startsWith("^(?!")) return null;
  let depth = 1;
  let inClass = false;
  for (let index = 4; index < source.length; index += 1) {
    const char = source[index];
    if (char === "\\") {
      index += 1;
      continue;
    }
    if (char === "[") inClass = true;
    else if (char === "]" && inClass) inClass = false;
    else if (!inClass && char === "(") depth += 1;
    else if (!inClass && char === ")") {
      depth -= 1;
      if (depth === 0) {
        const inner = source.slice(4, index);
        const rest = source.slice(index + 1);
        if (!inner || !rest) return null;
        return {
          negative: `^(?:${inner})`,
          positive: `^(?:${rest})`,
        };
      }
    }
  }
  return null;
}

function simplePatternCompatible(source) {
  return !STRING_PATTERN_INCOMPATIBLE.some((pattern) => pattern.test(source));
}

function patternCompatible(payload) {
  if (!payload || typeof payload.source !== "string") return false;
  if (!/^[iu]*$/.test(payload.flags ?? "")) return false;
  if (simplePatternCompatible(payload.source)) return true;
  const lookahead = parseLeadingNegativeLookahead(payload.source);
  return (
    lookahead !== null &&
    simplePatternCompatible(lookahead.negative) &&
    simplePatternCompatible(lookahead.positive)
  );
}

function lenientGraphqlEnumCheck(check) {
  return (
    typeof check?.annotations?.title === "string" &&
    check.annotations.title.startsWith("enum(") &&
    typeof check.annotations.description === "string" &&
    check.annotations.description.endsWith("or any string the server adds later")
  );
}

function otherTypenameExclusions(check) {
  if (
    check?.annotations?.title !== "otherTypename" ||
    typeof check.annotations.message !== "string"
  ) {
    return null;
  }
  return [...check.annotations.message.matchAll(/"([^"\\]*)"/g)].map((match) => match[1]);
}

function checkSupport(check, tag) {
  if (check?._tag === "FilterGroup") {
    return (check.checks ?? []).every((nested) => checkSupport(nested, tag));
  }
  if (lenientGraphqlEnumCheck(check) || otherTypenameExclusions(check)) return tag === "String";
  const known = knownChecks.get(check);
  if (known === "jsNonBlank" || known === "gitRefNonBlank" || known === "pairedSurrogates" || known === "nonEmptyString" || known === "reservedLocalHostId" || known === "reservedMcpServerName") {
    return tag === "String";
  }
  if (known === "uniqueArrayId" || known === "uniqueArrayName") return tag === "Arrays";
  if (known === "easIdleBelowSession" || known === "snapshotModifier" || known === "previewViewportArea") {
    return tag === "Objects";
  }
  const id = check?.annotations?.representation?.id;
  const payload = check?.annotations?.representation?.payload;
  if (!id) return false;
  if (tag === "String") {
    if (id === "effect/schema/isMaxLength" || id === "effect/schema/isMinLength") return true;
    if (id === "effect/schema/isMaxCodePoints" || id === "effect/schema/isMinCodePoints") return true;
    if (id === "effect/schema/isUUID") return true;
    if (id === "effect/schema/isPattern") return patternCompatible(payload);
    return id === "effect/schema/isTrimmed";
  }
  if (tag === "Number") {
    return [
      "effect/schema/isInt",
      "effect/schema/isGreaterThanOrEqualTo",
      "effect/schema/isLessThanOrEqualTo",
      "effect/schema/isBetween",
      "effect/schema/isGreaterThan",
      "effect/schema/isLessThan",
      "effect/schema/isFinite",
    ].includes(id);
  }
  if (tag === "Arrays") {
    return id === "effect/schema/isMaxLength" || id === "effect/schema/isMinLength";
  }
  if (tag === "Objects") {
    return id === "effect/schema/isMaxProperties";
  }
  return false;
}

function defectTransformKind(ast) {
  if (ast?._tag !== "Unknown" || ast.encoding?.length !== 1) return null;
  const link = ast.encoding[0];
  const decode = link?.transformation?.decode;
  const encode = link?.transformation?.encode;
  if (decode?._tag !== "Transform" || encode?._tag !== "Transform") return null;
  if (declarationRepresentation(link.to) !== "effect/schema/Json") return null;
  const decodeSource = decode.transform?.toString() ?? "";
  const encodeSource = encode.transform?.toString() ?? "";
  return decodeSource.includes("isJsonError(input) ? decodeJsonError(input) : input") &&
    encodeSource.includes("encodeJsonError")
    ? "defect"
    : null;
}

function knownTransformKind(ast) {
  if (ast.encoding?.length !== 1) return null;
  return knownTransformations.get(ast.encoding[0]?.transformation) ?? null;
}

function specialTransformKind(ast) {
  if (ast.encoding?.length !== 1) return null;
  return specialTransformations.get(ast.encoding[0]?.transformation) ?? null;
}

function stripUndefinedFromOptional(ast) {
  if (ast._tag !== "Union") return { ...ast, encoding: [] };
  const types = (ast.types ?? []).filter((member) => member._tag !== "Undefined");
  if (types.length === 1) return types[0];
  return { ...ast, types, encoding: [] };
}

function wireAcceptsNull(ast) {
  if (ast?._tag === "Null") return true;
  return ast?._tag === "Union" && (ast.types ?? []).some((member) => wireAcceptsNull(member));
}

const decodingDefaultCache = new WeakMap();
function decodingDefaultInfo(ast) {
  if (!ast || typeof ast !== "object") return null;
  if (decodingDefaultCache.has(ast)) return decodingDefaultCache.get(ast);
  let result = null;
  if (ast.encoding?.length === 1) {
    const transformation = ast.encoding[0]?.transformation;
    const decode = transformation?.decode;
    const encode = transformation?.encode;
    const source = decode?.transform?.toString() ?? "";
    if (
      decode?._tag === "TransformOptionalEffect" &&
      encode?._tag === "Passthrough" &&
      source.includes("Option.filter(o, Predicate.isNotUndefined)") &&
      source.includes("Effect.mapEager(defaultValue, Option.some)")
    ) {
      try {
        const first = Effect.runSync(decode.transform(Option.none()));
        const second = Effect.runSync(decode.transform(Option.none()));
        if (first?._tag === "Some" && second?._tag === "Some") {
          const firstValue = wire(first.value);
          const secondValue = wire(second.value);
          if (
            wellFormed(firstValue) &&
            stableJson(firstValue) === stableJson(secondValue) &&
            stableJson(firstValue) !== undefined
          ) {
            const wireTypes =
              ast.encoding[0]?.to?._tag === "Union" ? (ast.encoding[0].to.types ?? []) : [];
            const hasUndefinedOnWire = wireTypes.some((member) => member._tag === "Undefined");
            const innerAcceptsNull = wireTypes
              .filter((member) => member._tag !== "Undefined")
              .some((member) => wireAcceptsNull(member));
            result = {
              core: stripUndefinedFromOptional(ast),
              value: firstValue,
              text: stableJson(firstValue),
              acceptsNullAsDefault: hasUndefinedOnWire && !innerAcceptsNull,
            };
          }
        }
      } catch {
        result = null;
      }
    }
  }
  decodingDefaultCache.set(ast, result);
  return result;
}

function constructorWireTarget(ast) {
  if (ast?._tag !== "Declaration" || ast.encoding?.length !== 1) return null;
  const link = ast.encoding[0];
  const decode = link?.transformation?.decode?._tag;
  const encode = link?.transformation?.encode?._tag;
  return decode === "Transform" && encode === "Passthrough" && link.to?._tag === "Objects"
    ? link.to
    : null;
}

function declarationRepresentation(ast) {
  return ast?.annotations?.representation?.id ?? null;
}

function nullOrOptionInner(ast) {
  if (ast?._tag !== "Declaration") return null;
  if (declarationRepresentation(ast) !== "effect/schema/Option") return null;
  const nullOrWire =
    ast.encoding?.length === 1 &&
    ast.encoding[0].to?._tag === "Union" &&
    ast.encoding[0].to.types?.some((member) => member._tag === "Null");
  return nullOrWire ? (ast.typeParameters?.[0] ?? null) : null;
}

// `Schema.catchDecoding(() => Effect.succeedSome(fallback))`: any decode failure becomes the
// fallback. The middleware is run, not pattern-matched: it must pass successes through untouched
// and recover a failure to the same JSON value every time.
const catchDecodingCache = new WeakMap();
function catchDecodingInfo(ast) {
  if (!ast || typeof ast !== "object") return null;
  if (catchDecodingCache.has(ast)) return catchDecodingCache.get(ast);
  let result = null;
  const link = ast.encoding?.length === 1 ? ast.encoding[0] : null;
  const transformation = link?.transformation;
  if (transformation?._tag === "Middleware" && link.to && !link.to.encoding?.length) {
    try {
      const sentinel = Symbol("catch-decoding-sentinel");
      const passed = Effect.runSync(transformation.decode(Effect.succeed(Option.some(sentinel)), {}));
      const failed = () =>
        Effect.runSync(
          transformation.decode(Effect.fail(new SchemaIssue.InvalidValue(Option.none())), {}),
        );
      const first = failed();
      const second = failed();
      const encoded = Effect.succeed(Option.some(sentinel));
      if (
        passed?._tag === "Some" &&
        passed.value === sentinel &&
        transformation.encode(encoded, {}) === encoded &&
        first?._tag === "Some" &&
        second?._tag === "Some"
      ) {
        const fallback = wire(first.value);
        if (wellFormed(fallback) && stableJson(fallback) === stableJson(wire(second.value))) {
          result = { inner: link.to, text: stableJson(fallback) };
        }
      }
    } catch {
      result = null;
    }
  }
  catchDecodingCache.set(ast, result);
  return result;
}

function forwardCompatibleOptionalInfo(ast) {
  if (ast?._tag !== "Union" || ast.encoding?.length !== 1) return null;
  const link = ast.encoding[0];
  const decode = link?.transformation?.decode;
  const encode = link?.transformation?.encode;
  const decodeSource = decode?.transform?.toString() ?? "";
  const encodeSource = encode?.transform?.toString() ?? "";
  if (
    link.to?._tag !== "Unknown" ||
    decode?._tag !== "TransformOptional" ||
    encode?._tag !== "TransformOptional" ||
    !decodeSource.includes("Option.isSome(decodeValue(raw.value))") ||
    !decodeSource.includes("Option.some(raw.value") ||
    !encodeSource.includes("raw.value !== undefined")
  ) {
    return null;
  }
  const elements = (ast.types ?? []).filter((member) => member._tag !== "Undefined");
  if (elements.length !== 1 || !(ast.types ?? []).some((member) => member._tag === "Undefined")) {
    return null;
  }
  return { element: elements[0] };
}

function forwardCompatibleArrayInfo(ast) {
  if (ast?._tag !== "Arrays" || ast.encoding?.length !== 1) return null;
  const link = ast.encoding[0];
  const decode = link?.transformation?.decode;
  const encode = link?.transformation?.encode;
  const decodeSource = decode?.transform?.toString() ?? "";
  const encodeSource = encode?.transform?.toString() ?? "";
  const filtersUnknown =
    decode?._tag === "Transform" &&
    encode?._tag === "Transform" &&
    decodeSource.includes("values.filter((value) => value !== undefined)") &&
    encodeSource.includes("values.filter((value) => value !== undefined)");
  if (!filtersUnknown || link.to?._tag !== "Arrays" || (link.to.rest?.length ?? 0) !== 1) return null;
  const wireElement = link.to.rest[0];
  if (wireElement?._tag !== "Union") return null;
  const elements = (wireElement.types ?? []).filter((member) => member._tag !== "Undefined");
  if (elements.length !== 1 || !(wireElement.types ?? []).some((member) => member._tag === "Undefined")) {
    return null;
  }
  return { element: elements[0] };
}

const analyzeActiveByRoot = new WeakMap();
function analyzeNode(ast, rootAst) {
  let active = analyzeActiveByRoot.get(rootAst);
  if (!active) {
    active = new Set();
    analyzeActiveByRoot.set(rootAst, active);
  }
  if (active.has(ast)) return { ok: true, reason: "recursive", deps: [] };
  active.add(ast);
  try {
    return analyzeNodeInner(ast, rootAst);
  } finally {
    active.delete(ast);
  }
}

function analyzeNodeInner(ast, rootAst) {
  const fail = (reason, deps = []) => ({ ok: false, reason, deps });
  if (!ast) return fail("missing-ast");
  if (manualTypes.has(ast)) return { ok: true, reason: "manual", deps: [] };
  if (ast !== rootAst && canonicalByAst.has(ast)) {
    return { ok: true, reason: "ref", deps: [canonicalByAst.get(ast)] };
  }

  const representation = declarationRepresentation(ast);
  if (ast._tag === "Declaration") {
    if (representation === "effect/schema/DateTimeUtc" || representation === "effect/schema/Json") {
      return { ok: true, reason: "builtin", deps: [] };
    }
    if (representation === "effect/schema/Option") {
      const inner = ast.typeParameters?.[0];
      if (!inner) return fail("declaration:option-missing-type");
      const innerResult = analyzeNode(inner, rootAst);
      return innerResult.ok ? { ok: true, reason: "option", deps: innerResult.deps } : innerResult;
    }
    if (representation === "effect/schema/Redacted") {
      const inner = ast.typeParameters?.[0];
      if (!inner) return fail("declaration:redacted-missing-type");
      const innerResult = analyzeNode(inner, rootAst);
      return innerResult.ok ? { ok: true, reason: "redacted", deps: innerResult.deps } : innerResult;
    }
    if (representation === "effect/schema/Uint8Array" || representation === "effect/schema/URL") {
      return { ok: true, reason: "builtin", deps: [] };
    }
    const wireTarget = constructorWireTarget(ast);
    if (!wireTarget)
      return fail(`declaration:${representation ?? ast.annotations?.identifier ?? "opaque"}`);
    return analyzeNode(wireTarget, rootAst);
  }

  const decodingDefault = decodingDefaultInfo(ast);
  if (decodingDefault) return analyzeNode(decodingDefault.core, rootAst);

  const catchDecoding = catchDecodingInfo(ast);
  if (catchDecoding) {
    const result = analyzeNode(catchDecoding.inner, rootAst);
    return result.ok ? { ok: true, reason: "catch-decoding", deps: result.deps } : result;
  }

  const forwardCompatibleOptional = forwardCompatibleOptionalInfo(ast);
  if (forwardCompatibleOptional) {
    const result = analyzeNode(forwardCompatibleOptional.element, rootAst);
    return result.ok ? { ok: true, reason: "forward-compatible-optional", deps: result.deps } : result;
  }

  const forwardCompatibleArray = forwardCompatibleArrayInfo(ast);
  if (forwardCompatibleArray) {
    const result = analyzeNode(forwardCompatibleArray.element, rootAst);
    return result.ok ? { ok: true, reason: "forward-compatible-array", deps: result.deps } : result;
  }

  if (
    ast.encoding?.length &&
    !(ast._tag === "String" && knownTransformKind(ast)) &&
    !specialTransformKind(ast) &&
    !defectTransformKind(ast)
  ) {
    const decode = ast.encoding[0]?.transformation?.decode?._tag ?? "?";
    const encode = ast.encoding[0]?.transformation?.encode?._tag ?? "?";
    return fail(`encoding:${decode}/${encode}`);
  }

  for (const check of ast.checks ?? []) {
    if (!checkSupport(check, ast._tag)) {
      return fail(`check:${check?.annotations?.representation?.id ?? "custom"}`);
    }
  }

  const deps = [];
  const child = (childAst) => {
    const result = analyzeNode(childAst, rootAst);
    deps.push(...result.deps);
    return result;
  };

  switch (ast._tag) {
    case "String":
    case "Boolean":
    case "Number":
    case "Null":
    case "Unknown":
    case "Any":
      return { ok: true, reason: "primitive", deps };
    case "Literal":
      return typeof ast.literal === "string" ||
        typeof ast.literal === "boolean" ||
        (typeof ast.literal === "number" &&
          Number.isFinite(ast.literal) &&
          !Object.is(ast.literal, -0))
        ? { ok: true, reason: "literal", deps }
        : fail("literal:unsupported");
    case "Undefined":
      return { ok: true, reason: "undefined-as-null", deps };
    case "Objects": {
      if ((ast.propertySignatures?.length ?? 0) > 0 && (ast.indexSignatures?.length ?? 0) > 0) {
        return fail("objects:mixed-index-signature");
      }
      for (const property of ast.propertySignatures ?? []) {
        const result = child(property.type);
        if (!result.ok) return { ...result, deps: [...result.deps, ...deps] };
      }
      for (const index of ast.indexSignatures ?? []) {
        if (index.parameter?._tag !== "String") {
          return fail("objects:refined-record-key");
        }
        const keyResult = child(index.parameter);
        if (!keyResult.ok) return { ...keyResult, deps: [...keyResult.deps, ...deps] };
        const result = child(index.type);
        if (!result.ok) return { ...result, deps: [...result.deps, ...deps] };
      }
      return { ok: true, reason: "object", deps };
    }
    case "Arrays": {
      if ((ast.rest?.length ?? 0) !== 1) return fail("arrays:tuple");
      const homogeneousNonEmpty = (ast.elements ?? []).every((element) => element === ast.rest[0]);
      if ((ast.elements?.length ?? 0) !== 0 && !homogeneousNonEmpty) return fail("arrays:tuple");
      const result = child(ast.rest[0]);
      return result.ok
        ? { ok: true, reason: "array", deps }
        : { ...result, deps: [...result.deps, ...deps] };
    }
    case "Union": {
      if ((ast.checks?.length ?? 0) > 0) return fail("union:refined");
      if ((ast.types?.length ?? 0) === 0) return fail("union:empty");
      for (const member of ast.types) {
        const result = child(member);
        if (!result.ok) return { ...result, deps: [...result.deps, ...deps] };
      }
      return { ok: true, reason: "union", deps };
    }
    case "Suspend": {
      let inner = null;
      try {
        inner = ast.thunk();
      } catch {
        return fail("suspend");
      }
      if (inner === rootAst) return { ok: true, reason: "recursive", deps };
      const result = child(inner);
      return result.ok
        ? { ok: true, reason: "suspend", deps }
        : { ...result, deps: [...result.deps, ...deps] };
    }
    case "TemplateLiteral":
      return fail("tag:TemplateLiteral");
    default:
      return fail(`tag:${ast._tag}`);
  }
}

const supportCache = new Map();
function supportExport(entry, stack = []) {
  const canonical = canonicalOf.get(entry) ?? entry;
  if (supportCache.has(canonical.key)) return supportCache.get(canonical.key);
  if (stack.includes(canonical.key)) return { ok: true, reason: "recursive-reference", deps: [] };
  const local = analyzeNode(canonical.ast, canonical.ast);
  if (!local.ok) {
    supportCache.set(canonical.key, local);
    return local;
  }
  const deps = [...new Map(local.deps.map((dep) => [dep.key, dep])).values()];
  for (const dep of deps) {
    const depSupport = supportExport(dep, [...stack, canonical.key]);
    if (!depSupport.ok) {
      const result = { ok: false, reason: `dep:${dep.name}:${depSupport.reason}`, deps };
      supportCache.set(canonical.key, result);
      return result;
    }
  }
  const result = { ok: true, reason: local.reason, deps };
  supportCache.set(canonical.key, result);
  return result;
}

for (const entry of entries) supportExport(entry);

function structuralWireAst(ast) {
  if (ast?._tag === "Declaration") {
    const wireTarget = constructorWireTarget(ast);
    if (wireTarget) return wireTarget;
  }
  return ast;
}

function sampleString(ast, variant) {
  const candidates = [
    "abc",
    "x",
    "default",
    "github",
    "linear",
    "local",
    "web",
    "image/png",
    "data:image/png;base64,AAAA",
    "https://example.com/",
    "http://localhost:3000/auth/callback",
    "2026-01-02",
    "12:34",
    "--theme-color",
    "red",
    "#fff",
    "#a1b2c3",
    "oaiapp_test",
    "gpu:0",
    "latest",
    "1.2.3",
    "owner/repo",
    "model/provider",
    "foo bar",
    "foo,bar",
    "refs/heads/main",
    "0123456789abcdef0123456789abcdef01234567",
    "018cc251-f400-7100-8100-000000000000",
    "HEAD",
    "sk_test",
    "value-1",
    "a_b-c",
    "abc123",
    "Abc123",
  ];
  const checks = ast.checks ?? [];
  const offset = variant % candidates.length;
  for (let index = 0; index < candidates.length; index += 1) {
    let candidate = candidates[(index + offset) % candidates.length];
    let valid = true;
    for (const check of checks) {
      const id = check?.annotations?.representation?.id;
      const payload = check?.annotations?.representation?.payload;
      if (knownChecks.get(check) === "jsNonBlank" && candidate.trim().length === 0) valid = false;
      if (knownChecks.get(check) === "gitRefNonBlank" && candidate.trim().length === 0)
        valid = false;
      if (knownChecks.get(check) === "nonEmptyString" && candidate.length === 0) valid = false;
      if (knownChecks.get(check) === "reservedLocalHostId" && candidate === "local") valid = false;
      if (id === "effect/schema/isMinLength" && candidate.length < payload.minLength) valid = false;
      if (id === "effect/schema/isMaxLength" && candidate.length > payload.maxLength) valid = false;
      if (id === "effect/schema/isMaxCodePoints" && [...candidate].length > payload.maxCodePoints)
        valid = false;
      if (id === "effect/schema/isMinCodePoints" && [...candidate].length < payload.minCodePoints)
        valid = false;
      if (id === "effect/schema/isUUID") {
        const version = payload.version ?? null;
        const uuidPattern = version
          ? new RegExp(`^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-${version}[0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12})$`)
          : /^([0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[1-8][0-9a-fA-F]{3}-[89abAB][0-9a-fA-F]{3}-[0-9a-fA-F]{12}|00000000-0000-0000-0000-000000000000|[fF]{8}-[fF]{4}-[fF]{4}-[fF]{4}-[fF]{12})$/;
        if (!uuidPattern.test(candidate)) valid = false;
      }
      if (
        id === "effect/schema/isPattern" &&
        !new RegExp(payload.source, payload.flags).test(candidate)
      ) {
        valid = false;
      }
      if (id === "effect/schema/isTrimmed" && candidate.trim() !== candidate) valid = false;
      const excludedTypenames = otherTypenameExclusions(check);
      if (excludedTypenames?.includes(candidate)) valid = false;
    }
    if (valid) return candidate;
  }
  return "abc";
}

function sampleNumber(ast, variant) {
  let minimum = variant === 0 ? 1 : 2;
  let maximum = Number.POSITIVE_INFINITY;
  let integer = false;
  for (const check of ast.checks ?? []) {
    const id = check?.annotations?.representation?.id;
    const payload = check?.annotations?.representation?.payload ?? {};
    if (id === "effect/schema/isInt") integer = true;
    if (id === "effect/schema/isGreaterThanOrEqualTo") minimum = Math.max(minimum, payload.minimum);
    if (id === "effect/schema/isGreaterThan")
      minimum = Math.max(minimum, Math.floor(payload.exclusiveMinimum) + 1);
    if (id === "effect/schema/isLessThanOrEqualTo") maximum = Math.min(maximum, payload.maximum);
    if (id === "effect/schema/isLessThan")
      maximum = Math.min(maximum, Math.ceil(payload.exclusiveMaximum) - 1);
    if (id === "effect/schema/isBetween") {
      minimum = Math.max(minimum, payload.minimum);
      maximum = Math.min(maximum, payload.maximum);
    }
  }
  if (!integer && variant === 1 && minimum <= 1.5 && maximum >= 1.5) return 1.5;
  const value = Number.isFinite(maximum) ? Math.min(minimum, maximum) : minimum;
  return integer ? Math.ceil(value) : value;
}

function sampleFieldType(ast, variant, depth) {
  const plan = splitOptional(ast);
  return sampleNode(plan.core, variant, depth);
}

function splitOptional(ast) {
  const decodingDefault = decodingDefaultInfo(ast);
  if (decodingDefault) {
    return {
      mode: "decodingDefault",
      core: decodingDefault.core,
      defaultText: decodingDefault.text,
      acceptsNullAsDefault: decodingDefault.acceptsNullAsDefault,
    };
  }
  const optional = ast.context?.isOptional === true;
  const optionInner = nullOrOptionInner(ast);
  if (optionInner) {
    return {
      mode: optional ? "nullableOptional" : "requiredNullable",
      core: optionInner,
    };
  }
  if (ast._tag !== "Union") {
    return { mode: optional ? "optionalKey" : "required", core: ast };
  }
  const types = ast.types ?? [];
  const hasUndefined = types.some((member) => member._tag === "Undefined");
  const hasNull = types.some((member) => member._tag === "Null");
  const rest = types.filter((member) => member._tag !== "Undefined" && member._tag !== "Null");
  if ((hasUndefined || hasNull) && rest.length > 0) {
    const core = rest.length === 1 ? rest[0] : { ...ast, types: rest };
    return optional ? { mode: "nullableOptional", core } : { mode: "requiredNullable", core };
  }
  return { mode: optional ? "optionalKey" : "required", core: ast };
}

function sampleNode(ast, variant = 0, depth = 0) {
  if (depth > 8) throw new Error("sample depth");
  if (manualSamples.has(ast)) return manualSamples.get(ast);
  if (canonicalByAst.has(ast) && depth > 0) {
    const canonical = canonicalByAst.get(ast);
    if (canonical.ast !== ast) return sampleNode(canonical.ast, variant, depth + 1);
  }
  if (canonicalByAst.has(ast) && depth > 0)
    return sampleExportSample(canonicalByAst.get(ast), variant, depth + 1);
  if (ast._tag === "Declaration") {
    const representation = declarationRepresentation(ast);
    if (representation === "effect/schema/DateTimeUtc") return "2026-01-02T03:04:05.678Z";
    if (representation === "effect/schema/Json")
      return variant === 0 ? { key: "value" } : ["value"];
    if (representation === "effect/schema/Redacted") {
      return sampleNode(ast.typeParameters[0], variant, depth + 1);
    }
    if (representation === "effect/schema/Uint8Array") return "AQID";
    if (representation === "effect/schema/URL") return "https://example.com/";
    if (representation === "effect/schema/Option") {
      return { _tag: "Some", value: sampleNode(ast.typeParameters[0], variant, depth + 1) };
    }
    const wireTarget = constructorWireTarget(ast);
    if (wireTarget) return sampleNode(wireTarget, variant, depth + 1);
  }
  const forwardCompatibleArray = forwardCompatibleArrayInfo(ast);
  if (forwardCompatibleArray) {
    return variant === 0 ? [] : [sampleNode(forwardCompatibleArray.element, variant, depth + 1)];
  }
  const decodingDefault = decodingDefaultInfo(ast);
  if (decodingDefault) return sampleNode(decodingDefault.core, variant, depth + 1);
  switch (ast._tag) {
    case "String":
      return sampleString(ast, variant);
    case "Number":
      return sampleNumber(ast, variant);
    case "Boolean":
      return variant % 2 === 0;
    case "Null":
    case "Undefined":
      return null;
    case "Unknown":
    case "Any":
      return variant === 0 ? { key: "value" } : ["value"];
    case "Literal":
      return ast.literal;
    case "Arrays": {
      const inherentMinLength = (ast.elements ?? []).every((element) => element === ast.rest[0])
        ? (ast.elements ?? []).length
        : 0;
      const minLength = (ast.checks ?? []).reduce((minimum, check) => {
        const id = check?.annotations?.representation?.id;
        const payload = check?.annotations?.representation?.payload;
        return id === "effect/schema/isMinLength" ? Math.max(minimum, payload.minLength) : minimum;
      }, inherentMinLength);
      if (minLength === 0 && variant === 0) return [];
      return [sampleNode(ast.rest[0], variant, depth + 1)];
    }
    case "Objects": {
      if ((ast.indexSignatures?.length ?? 0) > 0) {
        if (variant === 0) return {};
        const key = sampleNode(ast.indexSignatures[0].parameter, variant, depth + 1);
        if (typeof key !== "string") throw new Error("cannot sample non-string record key");
        return { [key]: sampleNode(ast.indexSignatures[0].type, variant, depth + 1) };
      }
      const object = {};
      for (const property of ast.propertySignatures ?? []) {
        const plan = splitOptional(property.type);
        const include = plan.mode === "required" || plan.mode === "requiredNullable" || variant > 0;
        if (!include) continue;
        object[property.name] = sampleFieldType(property.type, variant, depth + 1);
      }
      return object;
    }
    case "Suspend":
      return sampleNode(ast.thunk(), variant, depth + 1);
    case "Union": {
      const nonNullish = ast.types.filter(
        (member) => member._tag !== "Null" && member._tag !== "Undefined",
      );
      const choices = nonNullish.length > 0 ? nonNullish : ast.types;
      return sampleNode(choices[variant % choices.length], variant, depth + 1);
    }
    default:
      throw new Error(`cannot sample ${ast._tag}`);
  }
}

function sampleExportSample(entry, variant, depth = 0) {
  if (depth > 8) throw new Error("recursive sample");
  return sampleNode(entry.ast, variant, depth + 1);
}

function decodeEncode(schema, input) {
  const codec = Schema.toCodecJson(schema);
  const decoded = Schema.decodeUnknownSync(codec)(input);
  const output = wire(Schema.encodeSync(codec)(decoded));
  return output;
}

function verifyValid(schema, rawInput) {
  try {
    const input = wire(rawInput);
    if (!wellFormed(input)) return null;
    const output = decodeEncode(schema, input);
    if (!wellFormed(output)) return null;
    return { input, output };
  } catch {
    return null;
  }
}

function stableJson(value) {
  return JSON.stringify(value);
}

function deterministicSeed(key) {
  const digest = NodeCrypto.createHash("sha256").update(key).digest();
  return digest.readUInt32LE(0);
}

function validVectors(entry) {
  const out = [];
  const seen = new Set();
  const push = (result) => {
    if (!result) return;
    const key = stableJson(result.input);
    if (seen.has(key)) return;
    seen.add(key);
    out.push({ in: stableJson(result.input), out: stableJson(result.output) });
  };
  for (let variant = 0; variant < 4 && out.length < 3; variant += 1) {
    try {
      push(verifyValid(entry.schema, sampleNode(entry.ast, variant)));
    } catch {
      // Arbitrary fallback below.
    }
  }
  if (out.length < 2) {
    try {
      const codec = Schema.toCodecJson(entry.schema);
      const sampled = Effect.runSync(
        Arbitrary.sampleEffect(Arbitrary.schema(entry.schema), {
          seed: deterministicSeed(entry.key),
          count: 16,
          size: 2,
        }),
      );
      for (const value of sampled) {
        try {
          const encoded = wire(Schema.encodeSync(codec)(value));
          push(verifyValid(entry.schema, encoded));
          if (out.length >= 2) break;
        } catch {
          // Keep sampling.
        }
      }
    } catch {
      // Some schema kinds have no useful arbitrary; authored samples may still exist.
    }
  }
  return out.slice(0, 3);
}

function rejects(schema, input) {
  try {
    Schema.decodeUnknownSync(Schema.toCodecJson(schema))(input);
    return false;
  } catch {
    return true;
  }
}

function invalidVectors(entry) {
  const ast = structuralWireAst(entry.ast);
  const candidates = [];
  if (ast?._tag === "Objects") candidates.push(null, [], true);
  else if (ast?._tag === "String") candidates.push(null, 0, true);
  else if (ast?._tag === "Number") candidates.push(null, "abc", true);
  else if (ast?._tag === "Boolean") candidates.push(null, "true", 0);
  else if (ast?._tag === "Arrays") candidates.push(null, {}, "abc");
  else if (ast?._tag === "Literal") {
    candidates.push(typeof ast.literal === "string" ? "__invalid_literal__" : "wrong", null);
  } else candidates.push(null, true, 0, "wrong", [], {});
  candidates.push({ definitelyUnexpectedType: true }, ["wrong"], "");
  const out = [];
  const validInputs = new Set(entry.valid.map((vector) => stableJson(vector.in)));
  const seen = new Set();
  for (const raw of candidates) {
    const input = wire(raw);
    if (!wellFormed(input)) continue;
    const key = stableJson(input);
    if (seen.has(key) || validInputs.has(key)) continue;
    seen.add(key);
    if (rejects(entry.schema, input)) out.push(stableJson(input));
    if (out.length === 2) break;
  }
  return out;
}

const supportedMatched = entries.filter((entry) => entry.matched && supportExport(entry).ok);
const sampleEntries = [];
const skippedByReason = new Map();
const skippedExamples = new Map();
const skip = (entry, reason) => {
  skippedByReason.set(reason, (skippedByReason.get(reason) ?? 0) + 1);
  if (!skippedExamples.has(reason)) skippedExamples.set(reason, []);
  const examples = skippedExamples.get(reason);
  if (examples.length < 8) examples.push(entry.key);
};
for (const entry of entries.filter((entry) => entry.matched)) {
  const support = supportExport(entry);
  if (!support.ok) {
    skip(entry, support.reason);
    continue;
  }
  const valid = validVectors(entry);
  if (valid.length === 0) {
    skip(entry, "no-ts-verified-valid-vector");
    continue;
  }
  const sampled = { ...entry, valid, invalid: [] };
  sampled.invalid = invalidVectors(sampled);
  sampleEntries.push(sampled);
}

const neededCanonical = new Set();
const addDeps = (entry) => {
  const canonical = canonicalOf.get(entry) ?? entry;
  if (neededCanonical.has(canonical.key)) return;
  neededCanonical.add(canonical.key);
  for (const dep of supportExport(canonical).deps ?? []) addDeps(dep);
};
for (const entry of sampleEntries) addDeps(entry);

class ModuleState {
  constructor(entryModuleName, source) {
    this.name = entryModuleName;
    this.source = source;
    this.items = [];
    this.auxByAst = new Map();
    this.usedNames = new Set();
  }
}
const moduleStates = new Map();
const moduleFor = (source, moduleName) => {
  if (!moduleStates.has(source)) moduleStates.set(source, new ModuleState(moduleName, source));
  return moduleStates.get(source);
};
for (const entry of entries) {
  const state = moduleFor(entry.source, entry.moduleName);
  state.usedNames.add(entry.name);
}

const patternRegistry = new Map();
function registerPattern(payload) {
  const key = `${payload.source}\0${payload.flags ?? ""}`;
  if (!patternRegistry.has(key)) {
    patternRegistry.set(key, {
      index: patternRegistry.size,
      source: payload.source,
      flags: payload.flags ?? "",
    });
  }
  return patternRegistry.get(key).index;
}

const ECMASCRIPT_WHITESPACE_CLASS_BODY = String.raw`\x09\x0A\x0B\x0C\x0D\x20\u{A0}\u{1680}\u{2000}-\u{200A}\u{2028}\u{2029}\u{202F}\u{205F}\u{3000}\u{FEFF}`;

function rewriteJsRegexSource(source) {
  let out = "";
  let inClass = false;
  for (let index = 0; index < source.length; index += 1) {
    const char = source[index];
    if (char === "\\") {
      const next = source[index + 1];
      if (next === undefined) {
        out += char;
        continue;
      }
      const positiveClass =
        next === "d"
          ? "0-9"
          : next === "w"
            ? "A-Za-z0-9_"
            : next === "s"
              ? ECMASCRIPT_WHITESPACE_CLASS_BODY
              : null;
      const replacement =
        next === "d"
          ? "[0-9]"
          : next === "D"
            ? "[^0-9]"
            : next === "w"
              ? "[A-Za-z0-9_]"
              : next === "W"
                ? "[^A-Za-z0-9_]"
                : next === "s"
                  ? `[${ECMASCRIPT_WHITESPACE_CLASS_BODY}]`
                  : next === "S"
                    ? `[^${ECMASCRIPT_WHITESPACE_CLASS_BODY}]`
                    : null;
      if (replacement === null) {
        out += char + next;
      } else if (inClass && positiveClass !== null) {
        out += positiveClass;
      } else {
        out += replacement;
      }
      index += 1;
      continue;
    }
    if (char === "[" && !inClass) inClass = true;
    else if (char === "]" && inClass) inClass = false;
    if (char === "." && !inClass) out += "[^\\n\\r\\u{2028}\\u{2029}]";
    else out += char;
  }
  return out;
}

function rustRegexSource(payload) {
  const rewritten = rewriteJsRegexSource(payload.source);
  if (!payload.flags.includes("i")) return rewritten;
  const ascii = /^[\x00-\x7F]*$/.test(payload.source);
  if (!payload.flags.includes("u") && ascii) return `(?i-u:${rewritten})`;
  return `(?i)${rewritten}`;
}

function rustTypePath(entry) {
  return `crate::generated::${entry.moduleName}::${entry.name}`;
}

function manualTypeForEntry(entry) {
  return manualExportTypes.get(entry.key) ?? manualTypes.get(entry.ast) ?? null;
}

function uniqueTypeName(state, baseName) {
  const baseType = rustTypeIdent(baseName, "Generated");
  if (!state.usedNames.has(baseType)) {
    state.usedNames.add(baseType);
    return baseType;
  }
  let index = 2;
  while (state.usedNames.has(`${baseType}${index}`)) index += 1;
  const name = `${baseType}${index}`;
  state.usedNames.add(name);
  return name;
}

function primitiveTypeUse(ast) {
  if (ast.encoding?.length || (ast.checks?.length ?? 0) !== 0) return null;
  switch (ast._tag) {
    case "String":
      return "String";
    case "Number":
      return "t3_contracts::js::JsNumber";
    case "Boolean":
      return "bool";
    case "Null":
    case "Undefined":
      return "()";
    case "Unknown":
    case "Any":
      return "serde_json::Value";
    default:
      return null;
  }
}

function typeUse(ast, suggestedName, state) {
  if (manualTypes.has(ast)) return manualTypes.get(ast);
  if (defectTransformKind(ast)) return "t3_contracts::js::DefectJson";
  const decodingDefault = decodingDefaultInfo(ast);
  if (decodingDefault) return typeUse(decodingDefault.core, suggestedName, state);
  if (forwardCompatibleArrayInfo(ast)) return namedType(ast, suggestedName, state);
  if (specialTransformKind(ast)) return namedType(ast, suggestedName, state);
  const primitive = primitiveTypeUse(ast);
  if (primitive) return primitive;
  if (canonicalByAst.has(ast)) return rustTypePath(canonicalByAst.get(ast));
  if (catchDecodingInfo(ast)) return namedType(ast, suggestedName, state);
  if (ast._tag === "Declaration") {
    const representation = declarationRepresentation(ast);
    if (representation === "effect/schema/Json") return "serde_json::Value";
    if (representation === "effect/schema/DateTimeUtc")
      return "t3_contracts::datetime::DateTimeUtc";
    if (representation === "effect/schema/Redacted") {
      return typeUse(ast.typeParameters[0], `${suggestedName}Value`, state);
    }
    if (representation === "effect/schema/Uint8Array") return "t3_contracts::js::JsUint8Array";
    if (representation === "effect/schema/URL") return "t3_contracts::js::JsUrl";
    if (representation === "effect/schema/Option") {
      const inner = typeUse(ast.typeParameters[0], `${suggestedName}Value`, state);
      return nullOrOptionInner(ast)
        ? `Option<${inner}>`
        : `t3_contracts::forward_compat::EffectOption<${inner}>`;
    }
  }
  if (!ast.encoding?.length && (ast.checks?.length ?? 0) === 0) {
    if (ast._tag === "Arrays" && (ast.elements?.length ?? 0) === 0) {
      return `Vec<${typeUse(ast.rest[0], `${suggestedName}Item`, state)}>`;
    }
    if (
      ast._tag === "Objects" &&
      (ast.indexSignatures?.length ?? 0) === 1 &&
      (ast.propertySignatures?.length ?? 0) === 0
    ) {
      if (plainRecordKey(ast.indexSignatures[0].parameter)) {
        return `t3_contracts::forward_compat::JsRecord<${typeUse(ast.indexSignatures[0].type, `${suggestedName}Value`, state)}>`;
      }
    }
  }
  if (
    ast._tag === "Arrays" &&
    (ast.checks?.length ?? 0) === 0 &&
    (ast.elements?.length ?? 0) === 0
  ) {
    return `Vec<${typeUse(ast.rest[0], `${suggestedName}Item`, state)}>`;
  }
  if (ast._tag === "Suspend") {
    return `Box<${typeUse(ast.thunk(), `${suggestedName}Nested`, state)}>`;
  }
  return namedType(ast, suggestedName, state);
}

function plainRecordKey(ast) {
  return ast?._tag === "String" && !ast.encoding?.length && (ast.checks?.length ?? 0) === 0;
}

function namedType(ast, suggestedName, state) {
  if (state.auxByAst.has(ast)) {
    return `crate::generated::${state.name}::${state.auxByAst.get(ast)}`;
  }
  const name = uniqueTypeName(state, suggestedName);
  state.auxByAst.set(ast, name);
  const item = emitDefinition(name, ast, state);
  state.items.push(item);
  return `crate::generated::${state.name}::${name}`;
}

function fieldPlan(ast) {
  const forwardCompatibleOptional = forwardCompatibleOptionalInfo(ast);
  if (forwardCompatibleOptional) {
    return { mode: "forwardCompatibleOptional", core: forwardCompatibleOptional.element };
  }
  return splitOptional(ast);
}

function serdeTypeForField(plan, suggestedName, state) {
  const inner = typeUse(plan.core, suggestedName, state);
  if (plan.mode === "decodingDefault") return inner;
  if (plan.mode === "nullableOptional")
    return `t3_contracts::forward_compat::NullableOptional<${inner}>`;
  if (
    plan.mode === "optionalKey" ||
    plan.mode === "requiredNullable" ||
    plan.mode === "forwardCompatibleOptional"
  ) {
    return `Option<${inner}>`;
  }
  return inner;
}

function fieldAttributes(plan) {
  if (plan.mode === "decodingDefault") {
    return [];
  }
  if (plan.mode === "nullableOptional") {
    return [
      '#[serde(default, skip_serializing_if = "t3_contracts::forward_compat::NullableOptional::is_absent")]',
    ];
  }
  if (plan.mode === "forwardCompatibleOptional") {
    return [
      '#[serde(default, with = "t3_contracts::forward_compat::forward_compatible_optional", skip_serializing_if = "Option::is_none")]',
    ];
  }
  if (plan.mode === "optionalKey") {
    return [
      '#[serde(default, with = "t3_contracts::forward_compat::optional_key", skip_serializing_if = "Option::is_none")]',
    ];
  }
  if (plan.mode === "requiredNullable") {
    return ['#[serde(with = "t3_contracts::forward_compat::required_nullable")]'];
  }
  return [];
}

function emitStructFields(properties, state, parentName, includePub = true, skipNames = new Set()) {
  const fields = [];
  for (const property of properties) {
    if (skipNames.has(property.name)) continue;
    const plan = fieldPlan(property.type);
    const ident = rustFieldIdent(property.name);
    const type = serdeTypeForField(
      plan,
      `${parentName}${rustTypeIdent(property.name, "Field")}`,
      state,
    );
    fields.push({
      wireName: property.name,
      ident,
      type,
      plan,
      attributes: fieldAttributes(plan),
      property,
      includePub,
    });
  }
  const usedIdents = new Set();
  for (const field of fields) {
    if (!usedIdents.has(field.ident)) {
      usedIdents.add(field.ident);
      continue;
    }
    let index = 2;
    while (usedIdents.has(`${field.ident}_${index}`)) index += 1;
    field.ident = `${field.ident}_${index}`;
    usedIdents.add(field.ident);
  }
  return fields;
}

function renderStructField(field, includeSerdeAttributes = true) {
  const lines = includeSerdeAttributes
    ? [...field.attributes, `#[serde(rename = ${rustString(field.wireName)})]`]
    : [];
  const visibility = field.includePub ? "pub " : "";
  lines.push(`${visibility}${field.ident}: ${field.type},`);
  return lines.join("\n");
}

function objectFieldHelper(plan) {
  if (plan.mode === "nullableOptional") return "nullable_optional";
  if (plan.mode === "optionalKey") return "optional_key";
  if (plan.mode === "forwardCompatibleOptional") return "forward_compatible_optional";
  return "required";
}

function objectFieldHelperArguments(plan) {
  if (plan.mode !== "decodingDefault") return objectFieldHelper(plan);
  const helper = plan.acceptsNullAsDefault ? "decoding_default_or_null" : "decoding_default";
  return `${helper}, ${rustString(plan.defaultText)}`;
}

function emitObjectDefinition(name, ast, state) {
  const fields = emitStructFields(ast.propertySignatures ?? [], state, name);
  const body = fields.length ? fields.map((field) => renderStructField(field)).join("\n") : "";
  const validations = validationLines(ast, "object", name).join("\n");
  const decodes = fields
    .map((field) => {
      const helperArguments = objectFieldHelperArguments(field.plan);
      return `let ${field.ident} = generated_object_field!(&mut object, ${rustString(field.wireName)}, ${helperArguments})?;`;
    })
    .join("\n");
  const initializers = fields.map((field) => `${field.ident},`).join("\n");
  const objectBinding = fields.length === 0 ? "_object" : "mut object";
  // Struct checks see the decoded value, so they run after field defaults are applied.
  const result = validations
    ? `let value = Self {
${initializers}
};
let serde_json::Value::Object(object) = serde_json::to_value(&value).map_err(<D::Error as serde::de::Error>::custom)? else {
return Err(<D::Error as serde::de::Error>::custom(${rustString(`${name}: expected an object`)}));
};
${validations}
Ok(value)`
    : `Ok(Self {
${initializers}
})`;
  return `#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct ${name} {
${body}
}

impl<'de> serde::Deserialize<'de> for ${name} {
fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
where
D: serde::Deserializer<'de>,
{
let ${objectBinding} = generated_object_guard!(deserializer)?;

${decodes}
${result}
}
}

`;
}

function literalSerdeSerialize(literal) {
  if (typeof literal === "string") return `serializer.serialize_str(${rustString(literal)})`;
  if (typeof literal === "boolean") return `serializer.serialize_bool(${literal})`;
  return `serde::Serialize::serialize(&t3_contracts::js::JsNumber(${literal}_f64), serializer)`;
}

function literalDeserializeCondition(literal) {
  if (typeof literal === "number") {
    return `value.as_f64().is_some_and(|number| number == ${literal}_f64)`;
  }
  return `value == serde_json::json!(${rustJsonLiteral(literal)})`;
}

function emitLiteralDefinition(name, literal) {
  return `#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ${name};

impl serde::Serialize for ${name} {
fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
where
S: serde::Serializer,
{
${literalSerdeSerialize(literal)}
}
}

impl<'de> serde::Deserialize<'de> for ${name} {
fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
where
D: serde::Deserializer<'de>,
{
let value = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
if ${literalDeserializeCondition(literal)} {
Ok(Self)
} else {
Err(<D::Error as serde::de::Error>::custom(concat!("expected literal ", ${rustString(JSON.stringify(literal))})))
}
}
}
`;
}

function validationLines(ast, valueExpr, errorPrefix) {
  const lines = [];
  const pushCheck = (condition, message) => {
    lines.push(
      `if !(${condition}) {\nreturn Err(<D::Error as serde::de::Error>::custom(${rustString(message)}));\n}`,
    );
  };
  for (const check of ast.checks ?? []) {
    const known = knownChecks.get(check);
    const id = check?.annotations?.representation?.id;
    const payload = check?.annotations?.representation?.payload ?? {};
    if (known === "jsNonBlank")
      pushCheck(
        `!t3_contracts::js::js_trim(&${valueExpr}).is_empty()`,
        `${errorPrefix}: blank string`,
      );
    else if (known === "gitRefNonBlank")
      pushCheck(
        `!t3_contracts::base::trim_ascii_whitespace(&${valueExpr}).is_empty()`,
        `${errorPrefix}: blank string`,
      );
    else if (known === "pairedSurrogates") {
      // Rust strings cannot contain unpaired surrogates, so serde's String decoding already enforces this.
    } else if (known === "nonEmptyString") {
      pushCheck(`!${valueExpr}.is_empty()`, `${errorPrefix}: empty string`);
    } else if (known === "reservedLocalHostId") {
      pushCheck(`${valueExpr} != "local"`, `${errorPrefix}: reserved local host id`);
    } else if (known === "reservedMcpServerName") {
      pushCheck(
        `${valueExpr} != "t3-code" && ${valueExpr} != "t3-code-direct"`,
        `${errorPrefix}: reserved MCP server name`,
      );
    } else if (known === "uniqueArrayId" || known === "uniqueArrayName") {
      const field = known === "uniqueArrayId" ? "id" : "name";
      pushCheck(
        `{
let mut seen = std::collections::HashSet::new();
${valueExpr}.iter().all(|item| {
let key = serde_json::to_value(&item.${field})
.ok()
.and_then(|value| value.as_str().map(str::to_owned))
.unwrap_or_default();
seen.insert(key)
})
}`,
        `${errorPrefix}: duplicate ${field}`,
      );
    } else if (known === "easIdleBelowSession") {
      pushCheck(
        `match (
${valueExpr}.get("idleMinutes").and_then(serde_json::Value::as_f64),
${valueExpr}.get("maxSessionMinutes").and_then(serde_json::Value::as_f64),
) {
(Some(idle), Some(maximum)) => idle < maximum,
_ => true,
}`,
        `${errorPrefix}: idle minutes must be smaller than session minutes`,
      );
    } else if (known === "snapshotModifier") {
      pushCheck(
        `["metaKey", "ctrlKey", "shiftKey", "altKey", "modKey"]
.iter()
.any(|key| ${valueExpr}.get(*key).and_then(serde_json::Value::as_bool).unwrap_or(false))`,
        `${errorPrefix}: snapshot shortcut requires a modifier`,
      );
    } else if (known === "previewViewportArea") {
      pushCheck(
        `match (
${valueExpr}.get("width").and_then(serde_json::Value::as_f64),
${valueExpr}.get("height").and_then(serde_json::Value::as_f64),
) {
(Some(width), Some(height)) => width * height <= 8_294_400.0,
_ => true,
}`,
        `${errorPrefix}: viewport area too large`,
      );
    } else if (id === "effect/schema/isMaxLength" && ast._tag === "String") {
      pushCheck(
        `t3_contracts::js::js_length(&${valueExpr}) <= ${payload.maxLength}`,
        `${errorPrefix}: length above ${payload.maxLength}`,
      );
    } else if (id === "effect/schema/isMinLength" && ast._tag === "String") {
      pushCheck(
        `t3_contracts::js::js_length(&${valueExpr}) >= ${payload.minLength}`,
        `${errorPrefix}: length below ${payload.minLength}`,
      );
    } else if (id === "effect/schema/isPattern") {
      const lookahead = parseLeadingNegativeLookahead(payload.source);
      if (lookahead && !simplePatternCompatible(payload.source)) {
        const negativeIndex = registerPattern({ source: lookahead.negative, flags: payload.flags ?? "" });
        const positiveIndex = registerPattern({ source: lookahead.positive, flags: payload.flags ?? "" });
        pushCheck(
          `!crate::generated::generated_pattern_${negativeIndex}(&${valueExpr}) && crate::generated::generated_pattern_${positiveIndex}(&${valueExpr})`,
          `${errorPrefix}: pattern mismatch`,
        );
      } else {
        const patternIndex = registerPattern(payload);
        pushCheck(
          `crate::generated::generated_pattern_${patternIndex}(&${valueExpr})`,
          `${errorPrefix}: pattern mismatch`,
        );
      }
    } else if (id === "effect/schema/isTrimmed") {
      pushCheck(
        `${valueExpr} == t3_contracts::js::js_trim(&${valueExpr})`,
        `${errorPrefix}: not trimmed`,
      );
    } else if (id === "effect/schema/isUUID") {
      const version = payload.version === null || payload.version === undefined
        ? "None"
        : `Some(${payload.version})`;
      pushCheck(
        `t3_contracts::js::is_uuid(&${valueExpr}, ${version})`,
        `${errorPrefix}: invalid UUID`,
      );
    } else if (id === "effect/schema/isMaxCodePoints") {
      pushCheck(
        `t3_contracts::js::code_point_length(&${valueExpr}) <= ${payload.maxCodePoints}`,
        `${errorPrefix}: code points above ${payload.maxCodePoints}`,
      );
    } else if (id === "effect/schema/isMinCodePoints") {
      pushCheck(
        `t3_contracts::js::code_point_length(&${valueExpr}) >= ${payload.minCodePoints}`,
        `${errorPrefix}: code points below ${payload.minCodePoints}`,
      );
    } else if (id === "effect/schema/isInt") {
      pushCheck(
        `${valueExpr}.fract() == 0.0 && ${valueExpr}.abs() <= 9_007_199_254_740_991.0`,
        `${errorPrefix}: expected an integer`,
      );
    } else if (id === "effect/schema/isGreaterThanOrEqualTo") {
      pushCheck(
        `${valueExpr} >= ${payload.minimum}_f64`,
        `${errorPrefix}: below ${payload.minimum}`,
      );
    } else if (id === "effect/schema/isGreaterThan") {
      pushCheck(
        `${valueExpr} > ${payload.exclusiveMinimum}_f64`,
        `${errorPrefix}: not above ${payload.exclusiveMinimum}`,
      );
    } else if (id === "effect/schema/isLessThanOrEqualTo") {
      pushCheck(
        `${valueExpr} <= ${payload.maximum}_f64`,
        `${errorPrefix}: above ${payload.maximum}`,
      );
    } else if (id === "effect/schema/isLessThan") {
      pushCheck(
        `${valueExpr} < ${payload.exclusiveMaximum}_f64`,
        `${errorPrefix}: not below ${payload.exclusiveMaximum}`,
      );
    } else if (id === "effect/schema/isBetween") {
      pushCheck(
        `${valueExpr} >= ${payload.minimum}_f64 && ${valueExpr} <= ${payload.maximum}_f64`,
        `${errorPrefix}: outside range`,
      );
    } else if (id === "effect/schema/isFinite") {
      pushCheck(`${valueExpr}.is_finite()`, `${errorPrefix}: not finite`);
    } else if (id === "effect/schema/isMaxProperties" && ast._tag === "Objects") {
      pushCheck(
        `${valueExpr}.len() <= ${payload.maxProperties}`,
        `${errorPrefix}: too many properties`,
      );
    } else if (
      (id === "effect/schema/isMaxLength" || id === "effect/schema/isMinLength") &&
      ast._tag === "Arrays"
    ) {
      const op = id === "effect/schema/isMaxLength" ? "<=" : ">=";
      const amount = payload.maxLength ?? payload.minLength;
      pushCheck(`${valueExpr}.len() ${op} ${amount}`, `${errorPrefix}: invalid length`);
    } else if (check?._tag === "FilterGroup") {
      lines.push(
        ...validationLines({ ...ast, checks: check.checks ?? [] }, valueExpr, errorPrefix),
      );
    } else if (lenientGraphqlEnumCheck(check)) {
      // Lenient GraphQL result enums accept every string by design.
    } else {
      const excludedTypenames = otherTypenameExclusions(check);
      if (excludedTypenames) {
        const condition =
          excludedTypenames.length === 0
            ? "true"
            : `!matches!(${valueExpr}.as_str(), ${excludedTypenames.map((value) => rustString(value)).join(" | ")})`;
        pushCheck(condition, `${errorPrefix}: excluded __typename`);
      }
    }
  }
  return lines;
}

function stringTransformExpression(rawExpr, kind) {
  if (kind === "trim") return `t3_contracts::js::js_trim(&${rawExpr}).to_string()`;
  if (kind === "cliArgs") return `t3_contracts::base::trim_unescaped_cli_arg_edges(&${rawExpr})`;
  if (kind === "gitRef")
    return `t3_contracts::base::trim_ascii_whitespace(&${rawExpr}).to_string()`;
  return rawExpr;
}

function emitStringNewtype(name, ast) {
  const transform = knownTransformKind(ast);
  const validations = validationLines(ast, "value", name).join("\n");
  return `#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize)]\n#[serde(transparent)]\npub struct ${name}(String);\n\nimpl<'de> serde::Deserialize<'de> for ${name} {\nfn deserialize<D>(deserializer: D) -> Result<Self, D::Error>\nwhere\nD: serde::Deserializer<'de>,\n{\nlet raw = <String as serde::Deserialize>::deserialize(deserializer)?;\nlet value = ${stringTransformExpression("raw", transform)};\n${validations}\nOk(Self(value))\n}\n}\n`;
}

function emitNumberNewtype(name, ast) {
  const validations = validationLines(ast, "value.0", name).join("\n");
  return `#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]\n#[serde(transparent)]\npub struct ${name}(t3_contracts::js::JsNumber);\n\nimpl<'de> serde::Deserialize<'de> for ${name} {\nfn deserialize<D>(deserializer: D) -> Result<Self, D::Error>\nwhere\nD: serde::Deserializer<'de>,\n{\nlet value = <t3_contracts::js::JsNumber as serde::Deserialize>::deserialize(deserializer)?;\n${validations}\nOk(Self(value))\n}\n}\n`;
}

function emitArrayNewtype(name, ast, state) {
  const inner = typeUse(ast.rest[0], `${name}Item`, state);
  const inherentMinimum = (ast.elements ?? []).every((element) => element === ast.rest[0])
    ? (ast.elements ?? []).length
    : 0;
  const inherentValidation = inherentMinimum
    ? `if !(value.len() >= ${inherentMinimum}) {\nreturn Err(<D::Error as serde::de::Error>::custom(${rustString(`${name}: invalid length`)}));\n}`
    : "";
  const validations = [inherentValidation, ...validationLines(ast, "value", name)].filter(Boolean).join("\n");
  return `#[derive(Debug, Clone, PartialEq, serde::Serialize)]\n#[serde(transparent)]\npub struct ${name}(Vec<${inner}>);\n\nimpl<'de> serde::Deserialize<'de> for ${name} {\nfn deserialize<D>(deserializer: D) -> Result<Self, D::Error>\nwhere\nD: serde::Deserializer<'de>,\n{\nlet value = <Vec<${inner}> as serde::Deserialize>::deserialize(deserializer)?;\n${validations}\nOk(Self(value))\n}\n}\n`;
}

function discriminatorInfo(ast) {
  if (ast._tag !== "Union") return null;
  const infos = [];
  for (const member of ast.types) {
    if (member._tag !== "Objects" || (member.indexSignatures?.length ?? 0) > 0) return null;
    let found = null;
    for (const key of ["type", "_tag", "kind"]) {
      const property = member.propertySignatures.find((candidate) => candidate.name === key);
      if (property?.type?._tag === "Literal" && typeof property.type.literal === "string") {
        found = { key, literal: property.type.literal, property };
        break;
      }
    }
    if (!found) return null;
    infos.push({ member, ...found });
  }
  if (new Set(infos.map((info) => info.key)).size !== 1) return null;
  if (new Set(infos.map((info) => info.literal)).size !== infos.length) return null;
  return { key: infos[0].key, members: infos };
}

function emitTaggedUnionDefinition(name, ast, state, info) {
  const used = new Set();
  const variants = [];
  const serializeArms = [];
  const variantFields = [];
  for (const memberInfo of info.members) {
    const variant = variantName(memberInfo.literal, used);
    const discriminantOptional = splitOptional(memberInfo.property.type).mode === "optionalKey";
    const fields = emitStructFields(
      memberInfo.member.propertySignatures,
      state,
      `${name}${variant}`,
      false,
      discriminantOptional ? new Set() : new Set([info.key]),
    );
    const wireFields = fields.filter((field) => field.wireName !== info.key);
    variants.push(`${variant} {
${fields.map((field) => `${field.ident}: ${field.type},`).join("\n")}
},`);
    variantFields.push({
      variant,
      literal: memberInfo.literal,
      member: memberInfo.member,
      fields,
      wireFields,
      discriminantOptional,
    });

    const bindings = fields.map((field) => field.ident).join(", ");
    const writes = [];
    for (const property of memberInfo.member.propertySignatures) {
      if (property.name === info.key) {
        if (!discriminantOptional) {
          writes.push(
            `object.serialize_entry(${rustString(info.key)}, ${rustString(memberInfo.literal)})?;`,
          );
          continue;
        }
      }
      const field = fields.find((candidate) => candidate.wireName === property.name);
      if (!field) continue;
      if (field.plan.mode === "optionalKey") {
        writes.push(`if let Some(value) = ${field.ident} {
object.serialize_entry(${rustString(field.wireName)}, value)?;
}`);
      } else if (field.plan.mode === "nullableOptional") {
        writes.push(`if !${field.ident}.is_absent() {
object.serialize_entry(${rustString(field.wireName)}, ${field.ident})?;
}`);
      } else {
        writes.push(`object.serialize_entry(${rustString(field.wireName)}, ${field.ident})?;`);
      }
    }
    serializeArms.push(`Self::${variant} { ${bindings} } => {
${writes.join("\n")}
}`);
  }
  const optionalTags = info.members.filter(
    (memberInfo) => splitOptional(memberInfo.property.type).mode === "optionalKey",
  );
  const defaultTag = optionalTags.length === 1 ? optionalTags[0].literal : null;
  const missingTagMessage = rustString(`missing field \`${info.key}\``);
  const invalidTagMessage = rustString(`expected a string \`${info.key}\``);
  const tagRead =
    defaultTag === null
      ? `let tag = match object.get(${rustString(info.key)}) {
Some(serde_json::Value::String(tag)) => tag.clone(),
Some(_) => {
return Err(<D::Error as serde::de::Error>::custom(${invalidTagMessage}));
}
None => {
return Err(<D::Error as serde::de::Error>::custom(${missingTagMessage}));
}
};`
      : `let default_tag_was_injected = !object.contains_key(${rustString(info.key)});
let tag = match object.get(${rustString(info.key)}) {
Some(serde_json::Value::String(tag)) => tag.clone(),
Some(_) => {
return Err(<D::Error as serde::de::Error>::custom(${invalidTagMessage}));
}
None => ${rustString(defaultTag)}.to_string(),
};`;
  const decodeArms = variantFields
    .map(({ variant, literal, fields, wireFields, discriminantOptional, member }) => {
      const validations = validationLines(member, "object", `${name}${variant}`).join("\n");
      const decodes = wireFields
        .map(
          (field) =>
            `let ${field.ident} = generated_object_field!(&mut object, ${rustString(field.wireName)}, ${objectFieldHelperArguments(field.plan)})?;`,
        )
        .join("\n");
      const initializers = fields
        .map((field) => {
          if (discriminantOptional && field.wireName === info.key) {
            if (defaultTag === literal) {
              return `${field.ident}: if default_tag_was_injected { None } else { Some(Default::default()) },`;
            }
            return `${field.ident}: Some(Default::default()),`;
          }
          return `${field.ident},`;
        })
        .join(" ");
      return `${rustString(literal)} => {
${validations}
${decodes}
Ok(Self::${variant} { ${initializers} })
},`;
    })
    .join("\n");
  return `#[derive(Debug, Clone, PartialEq)]
pub enum ${name} {
${variants.join("\n")}
}

impl<'de> serde::Deserialize<'de> for ${name} {
fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
where
D: serde::Deserializer<'de>,
{
let mut object = generated_object_guard!(deserializer)?;
${tagRead}
match tag.as_str() {
${decodeArms}
_ => Err(<D::Error as serde::de::Error>::custom(format!("unknown \`${info.key}\` variant: {}", tag))),
}
}
}

impl serde::Serialize for ${name} {
fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
where
S: serde::Serializer,
{
use serde::ser::SerializeMap as _;
let mut object = serializer.serialize_map(None)?;
match self {
${serializeArms.join("\n")}
}
object.end()
}
}

`;
}

function emitLiteralUnionDefinition(name, ast) {
  const used = new Set();
  const variants = ast.types.map((member) => {
    const variant = variantName(member.literal, used);
    return `#[serde(rename = ${rustString(member.literal)})]\n${variant},`;
  });
  return `#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]\npub enum ${name} {\n${variants.join("\n")}\n}\n`;
}

function emitUntaggedUnionDefinition(name, ast, state) {
  const used = new Set();
  const variants = [];
  const attempts = [];
  ast.types.forEach((member, index) => {
    const base = member._tag === "Literal" ? String(member.literal) : `${name}Member${index + 1}`;
    const variant = variantName(base, used);
    const inner = typeUse(member, `${name}${variant}`, state);
    variants.push(`${variant}(${inner}),`);
    attempts.push(
      `if let Ok(value) = serde_json::from_value::<${inner}>(raw.clone()) {\nreturn Ok(Self::${variant}(value));\n}`,
    );
  });
  return `#[derive(Debug, Clone, PartialEq, serde::Serialize)]\n#[serde(untagged)]\npub enum ${name} {\n${variants.join("\n")}\n}\n\nimpl<'de> serde::Deserialize<'de> for ${name} {\nfn deserialize<D>(deserializer: D) -> Result<Self, D::Error>\nwhere\nD: serde::Deserializer<'de>,\n{\nlet raw = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;\n${attempts.join("\n")}\nErr(<D::Error as serde::de::Error>::custom("data did not match any untagged union variant"))\n}\n}\n`;
}

function emitDefinition(name, inputAst, state) {
  const ast = structuralWireAst(inputAst);
  if (defectTransformKind(ast)) return `pub type ${name} = t3_contracts::js::DefectJson;\n`;
  const decodingDefault = decodingDefaultInfo(ast);
  if (decodingDefault) return emitDefinition(name, decodingDefault.core, state);
  const catchDecoding = catchDecodingInfo(ast);
  if (catchDecoding) {
    const inner = typeUse(catchDecoding.inner, `${name}Value`, state);
    return `#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct ${name}(${inner});

impl<'de> serde::Deserialize<'de> for ${name} {
fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
where
D: serde::Deserializer<'de>,
{
let raw = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
match serde_json::from_value::<${inner}>(raw) {
Ok(value) => Ok(Self(value)),
Err(_) => serde_json::from_str::<${inner}>(${rustString(catchDecoding.text)})
.map(Self)
.map_err(<D::Error as serde::de::Error>::custom),
}
}
}
`;
  }
  const specialTransform = specialTransformKind(ast);
  if (specialTransform === "legacyProviderOptionSelections") {
    const inner = typeUse(ast.rest[0], `${name}Item`, state);
    return `#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct ${name}(Vec<${inner}>);

impl<'de> serde::Deserialize<'de> for ${name} {
fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
where
D: serde::Deserializer<'de>,
{
let raw = <serde_json::Value as serde::Deserialize>::deserialize(deserializer)?;
match raw {
serde_json::Value::Array(values) => serde_json::from_value::<Vec<${inner}>>(serde_json::Value::Array(values))
.map(Self)
.map_err(<D::Error as serde::de::Error>::custom),
serde_json::Value::Object(object) => {
let object = serde_json::from_value::<t3_contracts::forward_compat::JsRecord<serde_json::Value>>(serde_json::Value::Object(object))
.map_err(<D::Error as serde::de::Error>::custom)?;
let mut entries = Vec::new();
for (raw_key, raw_value) in object.entries() {
let id = t3_contracts::js::js_trim(raw_key).to_string();
if id.is_empty() {
continue;
}
let value = match raw_value {
serde_json::Value::String(value) => {
let trimmed = t3_contracts::js::js_trim(value).to_string();
if trimmed.is_empty() {
continue;
}
serde_json::Value::String(trimmed)
}
serde_json::Value::Bool(value) => serde_json::Value::Bool(*value),
_ => continue,
};
let item = serde_json::from_value::<${inner}>(serde_json::json!({ "id": id, "value": value }))
.map_err(<D::Error as serde::de::Error>::custom)?;
entries.push(item);
}
Ok(Self(entries))
}
_ => Err(<D::Error as serde::de::Error>::custom("expected an array or legacy options object")),
}
}
}
`;
  }
  if (specialTransform === "modelSelection" || specialTransform === "providerInstanceEnvironmentVariable") {
    const fields = emitStructFields(ast.propertySignatures ?? [], state, name);
    const body = fields
      .map((field) => renderStructField(field, specialTransform !== "providerInstanceEnvironmentVariable"))
      .join("\n");
    const fieldByName = Object.fromEntries(fields.map((field) => [field.wireName, field]));
    let decodes = "";
    let initializers = "";
    if (specialTransform === "modelSelection") {
      decodes = `let instance_id_raw = match object.remove("instanceId") {
Some(value) => Some(value),
None => object.get("provider").and_then(serde_json::Value::as_str).map(str::to_owned).map(serde_json::Value::String),
}
.ok_or_else(|| <D::Error as serde::de::Error>::custom("missing field \`instanceId\`"))?;
let ${fieldByName.instanceId.ident} = serde_json::from_value::<${fieldByName.instanceId.type}>(instance_id_raw).map_err(<D::Error as serde::de::Error>::custom)?;
let ${fieldByName.model.ident} = generated_object_field!(&mut object, "model", required)?;
let ${fieldByName.options.ident} = match object.remove("options") {
None | Some(serde_json::Value::Null) => None,
Some(value) => serde_json::from_value::<${fieldByName.options.type}>(value).map_err(<D::Error as serde::de::Error>::custom)?,
};`;
      initializers = `${fieldByName.instanceId.ident}, ${fieldByName.model.ident}, ${fieldByName.options.ident},`;
    } else {
      // The stored wire form: `value` is a defaulted string, `sensitive` a defaulted boolean, and a
      // secret reference travels only in `secret`, which forces `sensitive` on decode.
      const storedFields = Object.fromEntries(
        (ast.encoding?.[0]?.to?.propertySignatures ?? []).map((property) => [property.name, property]),
      );
      const storedPlan = (key) => {
        if (!storedFields[key]) throw new Error(`${name}: stored field ${key} is missing`);
        return fieldPlan(storedFields[key].type);
      };
      const valuePlan = storedPlan("value");
      const sensitivePlan = storedPlan("sensitive");
      const secretPlan = storedPlan("secret");
      if (valuePlan.mode !== "decodingDefault" || sensitivePlan.mode !== "decodingDefault" || secretPlan.mode !== "optionalKey") {
        throw new Error(`${name}: unexpected stored field shape`);
      }
      const storedValueType = typeUse(valuePlan.core, `${name}StoredValue`, state);
      const secretType = typeUse(secretPlan.core, `${name}Secret`, state);
      decodes = `let ${fieldByName.name.ident} = generated_object_field!(&mut object, "name", required)?;
let stored_value: ${storedValueType} = generated_object_field!(&mut object, "value", ${objectFieldHelperArguments(valuePlan)})?;
let stored_sensitive: bool = generated_object_field!(&mut object, "sensitive", ${objectFieldHelperArguments(sensitivePlan)})?;
let ${fieldByName.valueRedacted.ident} = generated_object_field!(&mut object, "valueRedacted", optional_key)?;
let secret: Option<${secretType}> = generated_object_field!(&mut object, "secret", optional_key)?;
let (wire_value, ${fieldByName.sensitive.ident}) = match secret {
Some(secret) => (serde_json::to_value(secret), true),
None => (serde_json::to_value(stored_value), stored_sensitive),
};
let ${fieldByName.value.ident} = wire_value
.and_then(serde_json::from_value::<${fieldByName.value.type}>)
.map_err(<D::Error as serde::de::Error>::custom)?;`;
      initializers = fields.map((field) => `${field.ident},`).join(" ");
    }
    const serializeImpl =
      specialTransform === "providerInstanceEnvironmentVariable"
        ? `
impl serde::Serialize for ${name} {
fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
where
S: serde::Serializer,
{
let canonical_value = serde_json::to_value(&self.${fieldByName.value.ident}).map_err(serde::ser::Error::custom)?;
let is_string = canonical_value.is_string();
let mut object = serde_json::Map::new();
object.insert("name".to_string(), serde_json::to_value(&self.${fieldByName.name.ident}).map_err(serde::ser::Error::custom)?);
object.insert(
"value".to_string(),
if is_string { canonical_value.clone() } else { serde_json::Value::String(String::new()) },
);
object.insert("sensitive".to_string(), serde_json::Value::Bool(self.${fieldByName.sensitive.ident}));
if let Some(value_redacted) = &self.${fieldByName.valueRedacted.ident} {
object.insert("valueRedacted".to_string(), serde_json::Value::Bool(*value_redacted));
}
if !is_string {
object.insert("secret".to_string(), canonical_value);
}
serde::Serialize::serialize(&object, serializer)
}
}
`
        : "";
    const derive = specialTransform === "providerInstanceEnvironmentVariable"
      ? "#[derive(Debug, Clone, PartialEq)]"
      : "#[derive(Debug, Clone, PartialEq, serde::Serialize)]";
    return `${derive}
pub struct ${name} {
${body}
}
${serializeImpl}

impl<'de> serde::Deserialize<'de> for ${name} {
fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
where
D: serde::Deserializer<'de>,
{
let mut object = generated_object_guard!(deserializer)?;
${decodes}
Ok(Self {
${initializers}
})
}
}
`;
  }
  const forwardCompatibleArray = forwardCompatibleArrayInfo(ast);
  if (forwardCompatibleArray) {
    const inner = typeUse(forwardCompatibleArray.element, `${name}Item`, state);
    return `#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct ${name}(Vec<${inner}>);

impl<'de> serde::Deserialize<'de> for ${name} {
fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
where
D: serde::Deserializer<'de>,
{
let raw = <Vec<serde_json::Value> as serde::Deserialize>::deserialize(deserializer)?;
Ok(Self(
raw
.into_iter()
.filter_map(|value| serde_json::from_value::<${inner}>(value).ok())
.collect(),
))
}
}
`;
  }
  if (ast._tag === "Objects") {
    if ((ast.indexSignatures?.length ?? 0) === 1 && (ast.propertySignatures?.length ?? 0) === 0) {
      const index = ast.indexSignatures[0];
      const valueType = typeUse(index.type, `${name}Value`, state);
      const recordValidations = validationLines(ast, "out.entries()", name).join("\n");
      if (plainRecordKey(index.parameter) && !recordValidations) {
        return `pub type ${name} = t3_contracts::forward_compat::JsRecord<${valueType}>;\n`;
      }
      const keyType = typeUse(index.parameter, `${name}Key`, state);
      const invalidKey = index.parameter.encoding?.length
        ? `return Err(<D::Error as serde::de::Error>::custom(format!("invalid record key: {}", _error)));`
        : "continue;";
      return `#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(transparent)]
pub struct ${name}(t3_contracts::forward_compat::JsRecord<${valueType}>);

impl<'de> serde::Deserialize<'de> for ${name} {
fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
where
D: serde::Deserializer<'de>,
{
let raw = <t3_contracts::forward_compat::JsRecord<serde_json::Value> as serde::Deserialize>::deserialize(deserializer)?;
let mut out = t3_contracts::forward_compat::JsRecord::from_entries(Vec::new());
for (wire_key, wire_value) in raw.entries() {
let key = match serde_json::from_value::<${keyType}>(serde_json::Value::String(wire_key.clone())) {
Ok(key) => match serde_json::to_value(key) {
Ok(serde_json::Value::String(key)) => key,
_ => return Err(<D::Error as serde::de::Error>::custom("record key did not encode as a string")),
},
Err(_error) => {
${invalidKey}
}
};
let value = serde_json::from_value::<${valueType}>(wire_value.clone()).map_err(<D::Error as serde::de::Error>::custom)?;
out.insert_replacing(key, value);
}
${recordValidations ? `${recordValidations}\n` : ""}Ok(Self(out))
}
}
`;
    }
    return emitObjectDefinition(name, ast, state);
  }
  if (ast._tag === "String") {
    if (!ast.encoding?.length && (ast.checks?.length ?? 0) === 0)
      return `pub type ${name} = String;\n`;
    return emitStringNewtype(name, ast);
  }
  if (ast._tag === "Number") {
    if ((ast.checks?.length ?? 0) === 0) return `pub type ${name} = t3_contracts::js::JsNumber;\n`;
    return emitNumberNewtype(name, ast);
  }
  if (ast._tag === "Boolean") return `pub type ${name} = bool;\n`;
  if (ast._tag === "Null" || ast._tag === "Undefined") return `pub type ${name} = ();\n`;
  if (ast._tag === "Unknown" || ast._tag === "Any")
    return `pub type ${name} = serde_json::Value;\n`;
  if (ast._tag === "Literal") return emitLiteralDefinition(name, ast.literal);
  if (ast._tag === "Suspend")
    return `pub type ${name} = Box<${typeUse(ast.thunk(), `${name}Nested`, state)}>;\n`;
  if (ast._tag === "Arrays") {
    if ((ast.checks?.length ?? 0) === 0) {
      return `pub type ${name} = Vec<${typeUse(ast.rest[0], `${name}Item`, state)}>;\n`;
    }
    return emitArrayNewtype(name, ast, state);
  }
  if (ast._tag === "Union") {
    const stringLiterals = ast.types.every(
      (member) => member._tag === "Literal" && typeof member.literal === "string",
    );
    if (stringLiterals) return emitLiteralUnionDefinition(name, ast);
    const tagInfo = discriminatorInfo(ast);
    if (tagInfo) return emitTaggedUnionDefinition(name, ast, state, tagInfo);
    const nullish = ast.types.filter(
      (member) => member._tag === "Null" || member._tag === "Undefined",
    );
    const rest = ast.types.filter(
      (member) => member._tag !== "Null" && member._tag !== "Undefined",
    );
    if (nullish.length > 0 && rest.length === 0) return `pub type ${name} = ();\n`;
    if (nullish.length > 0 && rest.length === 1) {
      return `pub type ${name} = Option<${typeUse(rest[0], `${name}Value`, state)}>;\n`;
    }
    return emitUntaggedUnionDefinition(name, ast, state);
  }
  if (ast._tag === "Declaration") {
    const representation = declarationRepresentation(ast);
    if (representation === "effect/schema/DateTimeUtc")
      return `pub type ${name} = t3_contracts::datetime::DateTimeUtc;\n`;
    if (representation === "effect/schema/Json") return `pub type ${name} = serde_json::Value;\n`;
    if (representation === "effect/schema/Redacted") {
      return `pub type ${name} = ${typeUse(ast.typeParameters[0], `${name}Value`, state)};\n`;
    }
    if (representation === "effect/schema/Uint8Array") {
      return `pub type ${name} = t3_contracts::js::JsUint8Array;\n`;
    }
    if (representation === "effect/schema/URL") return `pub type ${name} = t3_contracts::js::JsUrl;\n`;
    if (representation === "effect/schema/Option") {
      return `pub type ${name} = t3_contracts::forward_compat::EffectOption<${typeUse(ast.typeParameters[0], `${name}Value`, state)}>;\n`;
    }
  }
  throw new Error(`cannot emit ${name}: ${ast._tag}`);
}

const selectedByKey = new Map(sampleEntries.map((entry) => [entry.key, entry]));
for (const entry of entries) {
  const canonical = canonicalOf.get(entry) ?? entry;
  if (!neededCanonical.has(canonical.key)) continue;
  const state = moduleFor(entry.source, entry.moduleName);
  if (entry !== canonical) {
    if (selectedByKey.has(entry.key)) {
      const primitive = primitiveTypeUse(entry.ast);
      state.items.push(`pub type ${entry.name} = ${primitive ?? rustTypePath(canonical)};\n`);
    }
    continue;
  }
  const manualType = manualTypeForEntry(entry);
  if (manualType) {
    state.items.push(`pub type ${entry.name} = ${manualType};\n`);
    continue;
  }
  const primitive = primitiveTypeUse(entry.ast);
  if (primitive) {
    state.items.push(`pub type ${entry.name} = ${primitive};\n`);
    continue;
  }
  state.items.push(emitDefinition(entry.name, entry.ast, state));
}

const moduleNames = [...moduleStates.values()].map((state) => state.name).sort();
NodeFS.rmSync(GENERATED_RUST, { recursive: true, force: true });
NodeFS.mkdirSync(GENERATED_RUST, { recursive: true });
for (const state of moduleStates.values()) {
  if (state.items.length === 0) continue;
  const content = `// @generated by rust/scripts/codegen-contracts.ts — DO NOT EDIT\n\n${state.items.join("\n")}`;
  NodeFS.writeFileSync(NodePath.join(GENERATED_RUST, `${state.name}.rs`), content);
}

const patternFunctions = [...patternRegistry.values()]
  .sort((a, b) => a.index - b.index)
  .map((pattern) => {
    const source = rustRegexSource(pattern);
    return `pub(crate) fn generated_pattern_${pattern.index}(value: &str) -> bool {\nstatic REGEX: std::sync::LazyLock<regex::Regex> =\nstd::sync::LazyLock::new(|| regex::Regex::new(${rustString(source)}).expect("generated regex must compile"));\nREGEX.is_match(value)\n}`;
  })
  .join("\n\n");
const emittedModules = [...moduleStates.values()].filter((state) => state.items.length > 0);
const objectGuardMacros = `macro_rules! generated_object_guard {
  ($deserializer:expr) => {
    t3_contracts::forward_compat::object_guard::object($deserializer)
  };
}

macro_rules! generated_object_field {
  ($object:expr, $key:expr, required) => {
    t3_contracts::forward_compat::object_guard::required::<_, D::Error>($object, $key)
  };
  ($object:expr, $key:expr, optional_key) => {
    t3_contracts::forward_compat::object_guard::optional_key::<_, D::Error>($object, $key)
  };
  ($object:expr, $key:expr, forward_compatible_optional) => {
    t3_contracts::forward_compat::object_guard::forward_compatible_optional::<_, D::Error>(
      $object, $key,
    )
  };
  ($object:expr, $key:expr, nullable_optional) => {
    t3_contracts::forward_compat::object_guard::nullable_optional::<_, D::Error>($object, $key)
  };
  ($object:expr, $key:expr, decoding_default, $default:expr) => {
    t3_contracts::forward_compat::object_guard::decoding_default::<_, D::Error>(
      $object, $key, $default,
    )
  };
  ($object:expr, $key:expr, decoding_default_or_null, $default:expr) => {
    t3_contracts::forward_compat::object_guard::decoding_default_or_null::<_, D::Error>(
      $object, $key, $default,
    )
  };
}

`;
const modContent = `// @generated by rust/scripts/codegen-contracts.ts — DO NOT EDIT\n\n${objectGuardMacros}${emittedModules
  .map((state) => `pub mod ${state.name};`)
  .sort()
  .join("\n")}\n\n${patternFunctions}\n`;
NodeFS.writeFileSync(NodePath.join(GENERATED_RUST, "mod.rs"), modContent);

const schemasFixture = {};
for (const entry of sampleEntries.sort((a, b) => a.key.localeCompare(b.key))) {
  schemasFixture[entry.key] = {
    name: entry.name,
    source: entry.source,
    valid: entry.valid,
    invalid: entry.invalid,
  };
}
const skipped = Object.fromEntries(
  [...skippedByReason.entries()].sort((a, b) => a[0].localeCompare(b[0])),
);
const fixture = {
  generatedBy: "rust/scripts/codegen-contracts.ts",
  everdoc: {
    ref: snapshot.meta?.ref,
    commit: snapshot.meta?.commit,
    contentHash: snapshot.contentHash,
  },
  sources: header([...new Set(sampleEntries.map((entry) => entry.source))].sort()).sources,
  notes: [
    "valid entries are exact JSON texts {in,out}: decode `in` with Schema.decodeUnknownSync(Schema.toCodecJson(schema)), encode the decoded value with Schema.encodeSync(Schema.toCodecJson(schema)), and compare Rust bytes with the exact `out` JSON text.",
    "invalid entries are inputs verified to be rejected by the same real TypeScript JSON codec.",
    "Schemas with opaque custom transformations are absent by design; generated Rust never falls back to serde_json::Value for them.",
  ],
  skipped,
  schemas: schemasFixture,
};
const fixtureText = `${JSON.stringify(fixture)}\n`;
NodeFS.mkdirSync(NodePath.join(GOLDEN, "contracts"), { recursive: true });
NodeFS.writeFileSync(NodePath.join(GOLDEN, GOLDEN_RELATIVE), fixtureText);

function testIdent(entry) {
  return rustFieldIdent(`generated_${entry.moduleName}_${entry.name}`);
}
function testTypePath(rustType) {
  return rustType.replaceAll("crate::generated::", "t3_contracts_generated::generated::");
}

const testLines = sampleEntries.map((entry) => {
  const type = testTypePath(
    manualTypeForEntry(entry) ??
      primitiveTypeUse(entry.ast) ??
      rustTypePath(canonicalOf.get(entry) ?? entry),
  );
  return `#[test]\nfn ${testIdent(entry)}() {\ncheck_schema::<${type}>(${rustString(entry.key)});\n}`;
});
const testContent = `// @generated by rust/scripts/codegen-contracts.ts — DO NOT EDIT\n\nuse serde_json::Value;\n\nstatic FIXTURE: std::sync::LazyLock<Value> =\nstd::sync::LazyLock::new(|| t3_parity_harness::load_golden_json(${rustString(GOLDEN_RELATIVE)}));\n\nfn fixture() -> &'static Value {\n&FIXTURE\n}\n\nfn check_schema<T>(key: &str)\nwhere\nT: serde::de::DeserializeOwned + serde::Serialize,\n{\nlet fixture = fixture();\nlet entry = fixture\n.get("schemas")\n.and_then(|schemas| schemas.get(key))\n.unwrap_or_else(|| panic!("missing schema {key}"));\nlet valid = entry\n.get("valid")\n.and_then(Value::as_array)\n.unwrap_or_else(|| panic!("missing valid vectors for {key}"));\nassert!(!valid.is_empty(), "no valid vectors for {key}");\nfor (index, vector) in valid.iter().enumerate() {\nlet input = vector\n.get("in")\n.and_then(Value::as_str)\n.unwrap_or_else(|| panic!("missing exact input for {key}/{index}"));\nlet expected = vector\n.get("out")\n.and_then(Value::as_str)\n.unwrap_or_else(|| panic!("missing exact output for {key}/{index}"));\nlet decoded: T = serde_json::from_str(input)\n.unwrap_or_else(|error| panic!("decode {key}/{index}: {error}"));\nlet actual = serde_json::to_string(&decoded)\n.unwrap_or_else(|error| panic!("encode {key}/{index}: {error}"));\nassert_eq!(actual, expected, "byte output differs for {key}/{index}");\n}\nlet invalid = entry\n.get("invalid")\n.and_then(Value::as_array)\n.expect("missing invalid vector array");\nfor (index, input) in invalid.iter().filter_map(Value::as_str).enumerate() {\nassert!(\nserde_json::from_str::<T>(input).is_err(),\n"TS-invalid input accepted by Rust for {key}/invalid{index}"\n);\n}\n}\n\n${testLines.join("\n\n")}\n`;
NodeFS.writeFileSync(GENERATED_TEST, testContent);

for (const file of [
  NodePath.join(GENERATED_RUST, "mod.rs"),
  ...emittedModules.map((state) => NodePath.join(GENERATED_RUST, `${state.name}.rs`)),
  GENERATED_TEST,
]) {
  execFileSync("rustfmt", ["--edition", "2024", file], { stdio: "pipe" });
}

const goldenBytes = NodeFS.statSync(NodePath.join(GOLDEN, GOLDEN_RELATIVE)).size;
console.log(`generated schemas             ${sampleEntries.length}`);
console.log(`generated Rust modules        ${emittedModules.length}`);
console.log(
  `golden vectors                valid ${sampleEntries.reduce((sum, entry) => sum + entry.valid.length, 0)}, invalid ${sampleEntries.reduce((sum, entry) => sum + entry.invalid.length, 0)}`,
);
console.log(`golden size                   ${goldenBytes} bytes`);
console.log(
  `skipped                       ${
    Object.entries(skipped)
      .map(([reason, count]) => `${reason}=${count}`)
      .join(", ") || "none"
  }`,
);
if (process.env.DEBUG_SKIPS) {
  for (const [reason, examples] of [...skippedExamples.entries()].sort((a, b) =>
    a[0].localeCompare(b[0]),
  )) {
    console.log(`skip-examples ${reason}: ${examples.join(", ")}`);
  }
}
if (importFailures.length > 0) {
  console.log(`import failures                 ${importFailures.length}`);
  for (const failure of importFailures)
    console.log(`import-failure ${failure.source}: ${failure.error}`);
}
console.log(`wrote ${NodePath.join(GENERATED_RUST, "mod.rs")}`);
console.log(`wrote ${GENERATED_TEST}`);
console.log(`wrote ${NodePath.join(GOLDEN, GOLDEN_RELATIVE)}`);
process.exit(0);
