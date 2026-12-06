// Shared golden-vector engine: runs inputs through the repo's real TS schemas (effect/Schema JSON
// codecs, effect/Arbitrary sampling) and records outputs. Imported by the wave exporters.
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeModule from "node:module";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

process.env.TZ = "UTC";

export const ROOT = NodePath.resolve(
  NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)),
  "../..",
);
export const GOLDEN = NodePath.join(ROOT, "rust/golden");
export const serverRequire = NodeModule.createRequire(
  NodePath.join(ROOT, "apps/server/package.json"),
);
export const fromServer = (spec: string) =>
  import(NodeURL.pathToFileURL(serverRequire.resolve(spec)).href);
export const repoModule = (relative: string) =>
  import(NodeURL.pathToFileURL(NodePath.join(ROOT, relative)).href);

export const Effect = await fromServer("effect/Effect");
export const Layer = await fromServer("effect/Layer");
export const Schema = await fromServer("effect/Schema");
export const Arbitrary = await fromServer("effect/Arbitrary");

export type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
export type JsonObject = { [key: string]: Json };

export const sourceHashes = (paths: ReadonlyArray<string>) =>
  Object.fromEntries(
    paths.map((relative) => [
      relative,
      NodeCrypto.createHash("sha256")
        .update(NodeFS.readFileSync(NodePath.join(ROOT, relative)))
        .digest("hex"),
    ]),
  );

export const makeHeader = (generatedBy: string) => (sources: ReadonlyArray<string>) => ({
  generatedBy,
  sources: sourceHashes(sources),
});

export const wire = (value: unknown): Json => JSON.parse(JSON.stringify(value)) as Json;

export const writeGolden = (relative: string, value: unknown) => {
  const target = NodePath.join(GOLDEN, relative);
  NodeFS.mkdirSync(NodePath.dirname(target), { recursive: true });
  NodeFS.writeFileSync(target, `${JSON.stringify(value, null, 2)}\n`);
  console.log(`wrote rust/golden/${relative} (${NodeFS.statSync(target).size} bytes)`);
};

export const isObject = (value: unknown): value is JsonObject =>
  typeof value === "object" && value !== null && !Array.isArray(value);

// serde_json rejects lone surrogates, and real clients never send them; keep samples well-formed.
export const wellFormed = (value: unknown): boolean =>
  typeof value === "string"
    ? value.isWellFormed()
    : Array.isArray(value)
      ? value.every(wellFormed)
      : isObject(value)
        ? Object.entries(value).every(([key, item]) => key.isWellFormed() && wellFormed(item))
        : true;

// Vector engine. Every schema runs through its JSON codec (Schema.toCodecJson), the same codec
// RpcSerialization.layerJson and HttpApi use on the wire.

export type Outcome = { ok: true; output: Json } | { ok: false };

// Schemas whose real wire is Schema.fromJsonString (a JSON text decoded with the schema itself, so
// optional keys reject null), not toCodecJson. DesktopBackendBootstrap travels this way over fd3/stdin.
export const JSON_STRING_WIRE = new WeakSet<object>();

export const wireCodec = (schema: any) => {
  if (!JSON_STRING_WIRE.has(schema)) {
    const codec = Schema.toCodecJson(schema);
    return {
      decode: (input: unknown) => Schema.decodeUnknownSync(codec)(input),
      encode: (value: unknown) => Schema.encodeUnknownSync(codec)(value),
    };
  }
  const codec = Schema.fromJsonString(schema);
  return {
    decode: (input: unknown) => Schema.decodeUnknownSync(codec)(JSON.stringify(input)),
    encode: (value: unknown) => JSON.parse(Schema.encodeUnknownSync(codec)(value) as string),
  };
};

export const roundTrip = (schema: unknown, input: unknown): Outcome => {
  const codec = wireCodec(schema);
  let decoded: unknown;
  try {
    decoded = codec.decode(input);
  } catch (error) {
    if (process.env.DEBUG_ROUNDTRIP) console.error(String(error).slice(0, 600));
    return { ok: false };
  }
  try {
    return { ok: true, output: wire(codec.encode(decoded)) };
  } catch {
    return { ok: false };
  }
};

export const sampleSchema = (schema: unknown, seed: number, count: number, size = 4): Json[] => {
  const codec = wireCodec(schema);
  let values: unknown[];
  try {
    values = Effect.runSync(
      Arbitrary.sampleEffect(Arbitrary.schema(schema), { seed, count: count * 4, size }),
    ) as unknown[];
  } catch {
    return [];
  }
  const out: Json[] = [];
  const seen = new Set<string>();
  for (const value of values) {
    let encoded: Json;
    try {
      encoded = wire(codec.encode(value));
    } catch {
      continue;
    }
    if (!wellFormed(encoded)) continue;
    const check = roundTrip(schema, encoded);
    if (!check.ok || JSON.stringify(check.output) !== JSON.stringify(encoded)) continue;
    const key = JSON.stringify(encoded);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(encoded);
    if (out.length === count) break;
  }
  return out;
};

export type SampleCase = { name: string; input: Json; ok: boolean; output?: Json };
export type MutationCase = {
  name: string;
  base: number;
  key: string;
  omit?: true;
  set?: Json;
  ok: boolean;
  outputSet?: JsonObject;
  outputOmit?: string[];
};

export const sampleCase = (schema: unknown, name: string, raw: Json): SampleCase => {
  // Evaluate exactly what the fixture stores: JSON drops undefined-valued keys.
  const input = wire(raw);
  const result = roundTrip(schema, input);
  return result.ok ? { name, input, ok: true, output: result.output } : { name, input, ok: false };
};

export const EXTRA_KEY = "__futureField__";
export const UNKNOWN_LITERAL = "__unknown_value__";

// Depth-1 mutations of one canonical sample, described as a patch so fixtures stay small. Output
// patches are relative to the base sample's own output and compare order-insensitively.
export const mutationValues = (
  key: string,
  value: Json | undefined,
  kind: PassthroughKind | undefined,
) => {
  const out: Array<[string, { omit?: true; set?: Json }]> = [];
  if (value !== undefined) out.push([`omit:${key}`, { omit: true }]);
  out.push([`null:${key}`, { set: null }]);
  if (kind === "value") return out;
  if (value === undefined) {
    out.push([`wrongType:${key}`, { set: 12345 }]);
    return out;
  }
  if (typeof value === "string") {
    out.push([`wrongType:${key}`, { set: 12345 }]);
    out.push([`empty:${key}`, { set: "" }]);
    out.push([`padded:${key}`, { set: `  ${value}  ` }]);
    out.push([`unknownLiteral:${key}`, { set: UNKNOWN_LITERAL }]);
  } else if (typeof value === "number") {
    out.push([`wrongType:${key}`, { set: String(value) }]);
    out.push([`negative:${key}`, { set: -1 }]);
    out.push([`fraction:${key}`, { set: 1.5 }]);
  } else if (typeof value === "boolean") {
    out.push([`wrongType:${key}`, { set: String(value) }]);
  } else if (Array.isArray(value)) {
    out.push([`wrongType:${key}`, { set: {} }]);
    if (kind === undefined) {
      out.push([`emptyArray:${key}`, { set: [] }]);
      out.push([`arrayWithUnknown:${key}`, { set: [...value, UNKNOWN_LITERAL] }]);
    }
  } else if (value !== null) {
    out.push([`wrongType:${key}`, { set: "x" }]);
  } else {
    out.push([`wrongType:${key}`, { set: "x" }]);
  }
  return out;
};

export const diffOutput = (base: JsonObject, next: JsonObject) => {
  const outputSet: JsonObject = {};
  const outputOmit: string[] = [];
  for (const [key, value] of Object.entries(next)) {
    if (!(key in base) || JSON.stringify(base[key]) !== JSON.stringify(value))
      outputSet[key] = value;
  }
  for (const key of Object.keys(base)) if (!(key in next)) outputOmit.push(key);
  return { outputSet, outputOmit };
};

export type PassthroughKind = "object" | "array" | "value";

export const structFieldNames = (schema: any): string[] =>
  schema?.fields ? Object.keys(schema.fields) : [];

export const mutate = (
  schema: unknown,
  samples: SampleCase[],
  baseIndex: number,
  passthrough: Record<string, PassthroughKind>,
  skipKeys: ReadonlyArray<string> = [],
): MutationCase[] => {
  const base = samples[baseIndex]!;
  if (!base.ok || !isObject(base.input) || !isObject(base.output)) {
    throw new Error(`mutation base ${base.name} must be a valid object`);
  }
  const baseInput = base.input;
  const baseOutput = base.output;
  const keys = [...new Set([...Object.keys(baseInput), ...structFieldNames(schema)])].filter(
    (key) => !skipKeys.includes(key),
  );
  const cases: MutationCase[] = [];
  const push = (name: string, key: string, patch: { omit?: true; set?: Json }) => {
    const input: JsonObject = { ...baseInput };
    if (patch.omit) delete input[key];
    else input[key] = patch.set!;
    const result = roundTrip(schema, input);
    const entry: MutationCase = { name, base: baseIndex, key, ...patch, ok: result.ok };
    if (result.ok) {
      if (!isObject(result.output)) throw new Error(`${name}: object schema produced non-object`);
      const { outputSet, outputOmit } = diffOutput(baseOutput, result.output);
      if (Object.keys(outputSet).length > 0) entry.outputSet = outputSet;
      if (outputOmit.length > 0) entry.outputOmit = outputOmit;
    }
    cases.push(entry);
  };
  for (const key of keys) {
    for (const [name, patch] of mutationValues(key, baseInput[key], passthrough[key])) {
      push(name, key, patch);
    }
  }
  push(`extra:${EXTRA_KEY}`, EXTRA_KEY, { set: { nested: [1, "two", null] } });
  return cases;
};

// Fields whose schema holds a struct stay opaque JSON in the Rust port unless the field's schema is
// itself one of the typed schemas listed for the same fixture. Decided from the schema AST, so a
// field that only ever samples as null is still declared.
export const stripNullish = (ast: any): any[] =>
  ast?._tag === "Union"
    ? ast.types.flatMap(stripNullish)
    : ast?._tag === "Undefined" || ast?._tag === "Null"
      ? []
      : [ast];
export const astHasObjects = (ast: any, depth = 0): boolean => {
  if (!ast || depth > 6) return false;
  if (ast._tag === "Objects") return true;
  if (ast._tag === "Suspend") return true;
  for (const child of [...(ast.types ?? []), ...(ast.rest ?? []), ...(ast.elements ?? [])]) {
    if (astHasObjects(child, depth + 1)) return true;
  }
  return false;
};
export const detectPassthrough = (
  schema: any,
  _samples: ReadonlyArray<Json>,
  typed: ReadonlySet<unknown>,
): Record<string, PassthroughKind> => {
  const result: Record<string, PassthroughKind> = {};
  const typedAsts = new Set([...typed].map((entry: any) => entry?.ast));
  const isTyped = (ast: any): boolean => {
    if (typedAsts.has(ast)) return true;
    const parts = stripNullish(ast);
    if (parts.length === 1 && parts[0] !== ast) return isTyped(parts[0]);
    if (parts.length === 1 && parts[0]?._tag === "Arrays") {
      const items = [...(parts[0].rest ?? []), ...(parts[0].elements ?? [])];
      return items.length > 0 && items.every((item: any) => isTyped(item));
    }
    return false;
  };
  for (const [key, field] of Object.entries((schema?.fields ?? {}) as Record<string, any>)) {
    const ast = field?.ast;
    if (!astHasObjects(ast) || isTyped(ast) || typed.has(field)) continue;
    const parts = stripNullish(ast);
    result[key] =
      parts.length === 1 && parts[0]._tag === "Arrays"
        ? "array"
        : parts.every((part: any) => part._tag === "Objects")
          ? "object"
          : "value";
  }
  return result;
};

export type SchemaVectors = {
  source: string;
  passthrough: Record<string, PassthroughKind>;
  samples: SampleCase[];
  mutations: MutationCase[];
};

export const structVectors = (options: {
  source: string;
  schema: any;
  authored?: ReadonlyArray<[string, Json]>;
  seed?: number;
  sampled?: number;
  size?: number;
  typed?: ReadonlySet<unknown>;
  passthrough?: Record<string, PassthroughKind>;
  skipMutationKeys?: ReadonlyArray<string>;
  mutateBases?: ReadonlyArray<number>;
}): SchemaVectors => {
  const authored = options.authored ?? [];
  const sampled =
    options.sampled === undefined || options.sampled === 0
      ? []
      : sampleSchema(options.schema, options.seed ?? 1, options.sampled, options.size);
  const samples = [
    ...authored.map(([name, input]) => sampleCase(options.schema, name, input)),
    ...sampled.map((input, index) => sampleCase(options.schema, `sample${index}`, input)),
  ];
  const valid = samples.filter((entry) => entry.ok).map((entry) => entry.input);
  const passthrough =
    options.passthrough ?? detectPassthrough(options.schema, valid, options.typed ?? new Set());
  const bases =
    options.mutateBases ??
    (() => {
      // Mutate the richest valid sample: the most keys, then the longest encoding.
      let best = -1;
      samples.forEach((entry, index) => {
        if (!entry.ok || !isObject(entry.input)) return;
        const current = best < 0 ? undefined : samples[best]!.input;
        const score = (value: Json) =>
          Object.keys(value as JsonObject).length * 1e6 + JSON.stringify(value).length;
        if (current === undefined || score(entry.input) > score(current)) best = index;
      });
      return best < 0 ? [] : [best];
    })();
  const mutations = bases.flatMap((index) =>
    mutate(options.schema, samples, index, passthrough, options.skipMutationKeys),
  );
  return { source: options.source, passthrough, samples, mutations };
};

export const literalVectors = (source: string, schema: any, extra: ReadonlyArray<Json> = []) => {
  const literals: Json[] = [...(schema.literals ?? [schema.literal])];
  const inputs: Json[] = [
    ...literals,
    ...extra,
    UNKNOWN_LITERAL,
    "",
    ` ${String(literals[0])}`,
    String(literals[0]).toUpperCase(),
    null,
    1,
  ];
  const seen = new Set<string>();
  const samples: SampleCase[] = [];
  for (const input of inputs) {
    const key = JSON.stringify(input);
    if (seen.has(key)) continue;
    seen.add(key);
    samples.push(sampleCase(schema, `literal:${key}`, input));
  }
  return { source, literals, passthrough: {}, samples, mutations: [] };
};

export const fnCase = (name: string, args: Json, output: unknown) => ({
  name,
  args,
  output: output === undefined ? null : wire(output),
});

// Union schemas: each variant sampled on its own so every tag appears; typed variants get mutations.
export const unionVectors = (options: {
  source: string;
  schema: any;
  tagKey: string;
  typedTags: ReadonlyArray<string>;
  seed: number;
  perVariant: number;
  size?: number;
  typed?: ReadonlySet<unknown>;
  authored?: ReadonlyArray<[string, Json]>;
}) => {
  const members: any[] = options.schema.members;
  const samples: SampleCase[] = [];
  const mutations: MutationCase[] = [];
  const passthroughByTag: Record<string, Record<string, PassthroughKind>> = {};
  const tags: string[] = [];
  for (const [name, input] of options.authored ?? []) {
    samples.push(sampleCase(options.schema, name, input));
  }
  members.forEach((member, memberIndex) => {
    const field = member.fields?.[options.tagKey];
    const memberTags: string[] = field?.literals ?? [field?.literal];
    tags.push(...memberTags);
    const sampled = sampleSchema(
      member,
      options.seed + memberIndex,
      options.perVariant * memberTags.length,
      options.size,
    );
    const start = samples.length;
    sampled.forEach((input, index) => {
      const tag = isObject(input) ? String(input[options.tagKey]) : "?";
      samples.push(sampleCase(options.schema, `${tag}#${index}`, input));
    });
    const typedHere = memberTags.filter((tag) => options.typedTags.includes(tag));
    if (typedHere.length === 0) return;
    const valid = samples.slice(start).filter((entry) => entry.ok);
    const passthrough = detectPassthrough(
      member,
      valid.map((entry) => entry.input),
      options.typed ?? new Set(),
    );
    for (const tag of typedHere) passthroughByTag[tag] = passthrough;
    let best = -1;
    for (let index = start; index < samples.length; index++) {
      const entry = samples[index]!;
      if (!entry.ok || !isObject(entry.input)) continue;
      if (!typedHere.includes(String(entry.input[options.tagKey]))) continue;
      if (
        best < 0 ||
        JSON.stringify(entry.input).length > JSON.stringify(samples[best]!.input).length
      )
        best = index;
    }
    if (best >= 0) mutations.push(...mutate(options.schema, samples, best, passthrough));
  });
  for (const tag of [UNKNOWN_LITERAL]) {
    samples.push(sampleCase(options.schema, `unknownTag:${tag}`, { [options.tagKey]: tag }));
  }
  samples.push(sampleCase(options.schema, "notAnObject", "x"));
  samples.push(sampleCase(options.schema, "missingTag", {}));
  return {
    source: options.source,
    tagKey: options.tagKey,
    tags,
    typedTags: options.typedTags,
    passthroughByTag,
    samples,
    mutations,
  };
};

export const countCases = (value: unknown): number => {
  if (Array.isArray(value)) return value.reduce((sum, item) => sum + countCases(item), 0);
  if (!isObject(value)) return 0;
  let total = 0;
  for (const [key, item] of Object.entries(value)) {
    if ((key === "samples" || key === "mutations" || key === "cases") && Array.isArray(item))
      total += item.length;
    else total += countCases(item);
  }
  return total;
};
