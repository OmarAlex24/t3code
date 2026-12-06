// Wave 1B golden fixtures: inputs are authored or sampled here with fixed seeds; every expected output
// comes from running the repo's real TS modules. Run from the repo root:
//   node rust/scripts/export-wave1b-goldens.ts
// Output JSON is byte-stable. wave1b_queries.sqlite differs only in migration timestamps.
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeModule from "node:module";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeSqlite from "node:sqlite";
import * as NodeURL from "node:url";

process.env.TZ = "UTC";

const ROOT = NodePath.resolve(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)), "../..");
const GOLDEN = NodePath.join(ROOT, "rust/golden");
const serverRequire = NodeModule.createRequire(NodePath.join(ROOT, "apps/server/package.json"));
const fromServer = (spec: string) =>
  import(NodeURL.pathToFileURL(serverRequire.resolve(spec)).href);
const repoModule = (relative: string) =>
  import(NodeURL.pathToFileURL(NodePath.join(ROOT, relative)).href);

const Effect = await fromServer("effect/Effect");
const Layer = await fromServer("effect/Layer");
const Schema = await fromServer("effect/Schema");
const Arbitrary = await fromServer("effect/Arbitrary");

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
type JsonObject = { [key: string]: Json };

const sourceHashes = (paths: ReadonlyArray<string>) =>
  Object.fromEntries(
    paths.map((relative) => [
      relative,
      NodeCrypto.createHash("sha256")
        .update(NodeFS.readFileSync(NodePath.join(ROOT, relative)))
        .digest("hex"),
    ]),
  );

const header = (sources: ReadonlyArray<string>) => ({
  generatedBy: "rust/scripts/export-wave1b-goldens.ts",
  sources: sourceHashes(sources),
});

const wire = (value: unknown): Json => JSON.parse(JSON.stringify(value)) as Json;

const writeGolden = (relative: string, value: unknown) => {
  const target = NodePath.join(GOLDEN, relative);
  NodeFS.mkdirSync(NodePath.dirname(target), { recursive: true });
  NodeFS.writeFileSync(target, `${JSON.stringify(value, null, 2)}\n`);
  console.log(`wrote rust/golden/${relative} (${NodeFS.statSync(target).size} bytes)`);
};

const isObject = (value: unknown): value is JsonObject =>
  typeof value === "object" && value !== null && !Array.isArray(value);

// serde_json rejects lone surrogates, and real clients never send them; keep samples well-formed.
const wellFormed = (value: unknown): boolean =>
  typeof value === "string"
    ? value.isWellFormed()
    : Array.isArray(value)
      ? value.every(wellFormed)
      : isObject(value)
        ? Object.entries(value).every(([key, item]) => key.isWellFormed() && wellFormed(item))
        : true;

// Vector engine. Every schema runs through its JSON codec (Schema.toCodecJson), the same codec
// RpcSerialization.layerJson and HttpApi use on the wire.

type Outcome = { ok: true; output: Json } | { ok: false };

// Schemas whose real wire is Schema.fromJsonString (a JSON text decoded with the schema itself, so
// optional keys reject null), not toCodecJson. DesktopBackendBootstrap travels this way over fd3/stdin.
const JSON_STRING_WIRE = new WeakSet<object>();

const wireCodec = (schema: any) => {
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

const roundTrip = (schema: unknown, input: unknown): Outcome => {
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

const sampleSchema = (schema: unknown, seed: number, count: number, size = 4): Json[] => {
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

type SampleCase = { name: string; input: Json; ok: boolean; output?: Json };
type MutationCase = {
  name: string;
  base: number;
  key: string;
  omit?: true;
  set?: Json;
  ok: boolean;
  outputSet?: JsonObject;
  outputOmit?: string[];
};

const sampleCase = (schema: unknown, name: string, raw: Json): SampleCase => {
  // Evaluate exactly what the fixture stores: JSON drops undefined-valued keys.
  const input = wire(raw);
  const result = roundTrip(schema, input);
  return result.ok ? { name, input, ok: true, output: result.output } : { name, input, ok: false };
};

const EXTRA_KEY = "__futureField__";
const UNKNOWN_LITERAL = "__unknown_value__";

// Depth-1 mutations of one canonical sample, described as a patch so fixtures stay small. Output
// patches are relative to the base sample's own output and compare order-insensitively.
const mutationValues = (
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

const diffOutput = (base: JsonObject, next: JsonObject) => {
  const outputSet: JsonObject = {};
  const outputOmit: string[] = [];
  for (const [key, value] of Object.entries(next)) {
    if (!(key in base) || JSON.stringify(base[key]) !== JSON.stringify(value))
      outputSet[key] = value;
  }
  for (const key of Object.keys(base)) if (!(key in next)) outputOmit.push(key);
  return { outputSet, outputOmit };
};

type PassthroughKind = "object" | "array" | "value";

const structFieldNames = (schema: any): string[] =>
  schema?.fields ? Object.keys(schema.fields) : [];

const mutate = (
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
const stripNullish = (ast: any): any[] =>
  ast?._tag === "Union"
    ? ast.types.flatMap(stripNullish)
    : ast?._tag === "Undefined" || ast?._tag === "Null"
      ? []
      : [ast];
const astHasObjects = (ast: any, depth = 0): boolean => {
  if (!ast || depth > 6) return false;
  if (ast._tag === "Objects") return true;
  if (ast._tag === "Suspend") return true;
  for (const child of [...(ast.types ?? []), ...(ast.rest ?? []), ...(ast.elements ?? [])]) {
    if (astHasObjects(child, depth + 1)) return true;
  }
  return false;
};
const detectPassthrough = (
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

type SchemaVectors = {
  source: string;
  passthrough: Record<string, PassthroughKind>;
  samples: SampleCase[];
  mutations: MutationCase[];
};

const structVectors = (options: {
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

const literalVectors = (source: string, schema: any, extra: ReadonlyArray<Json> = []) => {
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

const fnCase = (name: string, args: Json, output: unknown) => ({
  name,
  args,
  output: output === undefined ? null : wire(output),
});

// Union schemas: each variant sampled on its own so every tag appears; typed variants get mutations.
const unionVectors = (options: {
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

const countCases = (value: unknown): number => {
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

const only = process.argv[2];
const wants = (section: string) => only === undefined || only === section;

// contracts/auth_server.json

const BASE_SOURCE = "packages/contracts/src/baseSchemas.ts";
const AUTH_SOURCE = "packages/contracts/src/auth.ts";
const BOOTSTRAP_SOURCE = "packages/contracts/src/desktopBootstrap.ts";
const DESKTOP_MANAGER_SOURCE = "apps/desktop/src/backend/DesktopBackendManager.ts";
const ENVIRONMENT_SOURCE = "packages/contracts/src/environment.ts";
const SERVER_SOURCE = "packages/contracts/src/server.ts";
const SETTINGS_SOURCE = "packages/contracts/src/settings.ts";
const PERMISSIONS_SOURCE = "packages/contracts/src/clientRpcPermissions.ts";
const EDITOR_SOURCE = "packages/contracts/src/editor.ts";

if (wants("auth")) {
  const base = await repoModule(BASE_SOURCE);
  const auth = await repoModule(AUTH_SOURCE);
  const bootstrap = await repoModule(BOOTSTRAP_SOURCE);
  const environment = await repoModule(ENVIRONMENT_SOURCE);
  const server = await repoModule(SERVER_SOURCE);
  const settings = await repoModule(SETTINGS_SOURCE);
  const permissions = await repoModule(PERMISSIONS_SOURCE);

  // ForwardCompatible* helpers exercised through one probe struct per helper.
  const Choice = Schema.Literals(["x", "y"]);
  const probes = {
    ForwardCompatibleOptional: Schema.Struct({
      required: Schema.String,
      value: base.ForwardCompatibleOptional(base.PositiveInt),
    }),
    ForwardCompatibleNullable: Schema.Struct({
      required: Schema.String,
      value: base.ForwardCompatibleNullable(base.TrimmedNonEmptyString),
    }),
    OmittedWhenNull: Schema.Struct({
      required: Schema.String,
      value: base.OmittedWhenNull(Choice),
    }),
    ForwardCompatibleArray: Schema.Struct({
      required: Schema.String,
      value: base.ForwardCompatibleArray(Choice),
    }),
    ForwardCompatibleUnionArray: Schema.Struct({
      required: Schema.String,
      value: base.ForwardCompatibleUnionArray(
        [
          Schema.Struct({ kind: Schema.Literal("a"), n: base.PositiveInt }),
          Schema.Struct({ kind: Schema.Literal("b"), s: base.TrimmedNonEmptyString }),
        ],
        "kind",
      ),
    }),
  };
  const probeValues: Json[] = [
    1,
    7,
    0,
    -1,
    1.5,
    "1",
    "x",
    "y",
    " x ",
    "z",
    "",
    "  ok  ",
    null,
    true,
    {},
    [],
    ["x"],
    ["x", "z", "y"],
    ["z"],
    [null, "x"],
    [1, "y"],
    [{ kind: "a", n: 1 }],
    [
      { kind: "a", n: 1 },
      { kind: "future", extra: true },
      { kind: "b", s: " t " },
    ],
    [{ kind: "a", n: 0 }],
    [{ kind: 3 }],
    [{ other: 1 }],
    ["a"],
  ];
  const forwardCompat = Object.fromEntries(
    Object.entries(probes).map(([name, schema]) => {
      const samples: SampleCase[] = [sampleCase(schema, "missing", { required: "r" })];
      for (const value of probeValues) {
        samples.push(
          sampleCase(schema, `value:${JSON.stringify(value)}`, { required: "r", value }),
        );
      }
      samples.push(sampleCase(schema, "missingRequired", { value: 1 }));
      return [name, { source: BASE_SOURCE, passthrough: {}, samples, mutations: [] }];
    }),
  );

  const ts = "2026-03-04T05:06:07.890Z";
  const descriptor = {
    policy: "remote-reachable",
    bootstrapMethods: ["desktop-bootstrap", "one-time-token"],
    sessionMethods: ["browser-session-cookie", "bearer-access-token", "dpop-access-token"],
    sessionCookieName: "t3_session",
    serverUpdateScope: "environment:maintain",
  };
  const capabilities = Object.fromEntries(
    Object.keys(environment.ExecutionEnvironmentCapabilities.fields).map((key) => [key, true]),
  ) as JsonObject;
  capabilities.fileAttachments = { maxUploadBytes: 10485760 };
  capabilities.serverSelfUpdate = "respawn";
  const capabilitiesDecoded = roundTrip(environment.ExecutionEnvironmentCapabilities, capabilities);
  const fullCapabilities = capabilitiesDecoded.ok ? capabilitiesDecoded.output : null;
  const envDescriptor = {
    environmentId: "env-1",
    label: "Studio",
    platform: { os: "linux", arch: "x64", machine: "server" },
    serverVersion: "0.0.99",
    orchestrationProtocolVersion: 2,
    databaseMigration: 131,
    capabilities: fullCapabilities,
  };

  const schemas: Record<string, unknown> = {};
  const lit = (name: string, schema: any, source: string, extra: Json[] = []) => {
    schemas[name] = literalVectors(source, schema, extra);
  };
  const struct = (name: string, options: Parameters<typeof structVectors>[0]) => {
    schemas[name] = structVectors(options);
  };

  lit("ServerAuthPolicy", auth.ServerAuthPolicy, AUTH_SOURCE);
  lit("ServerAuthBootstrapMethod", auth.ServerAuthBootstrapMethod, AUTH_SOURCE);
  lit("ServerAuthSessionMethod", auth.ServerAuthSessionMethod, AUTH_SOURCE);
  lit("AuthEnvironmentScope", auth.AuthEnvironmentScope, AUTH_SOURCE);
  lit("AuthGrantScope", auth.AuthGrantScope, AUTH_SOURCE, ["review:write"]);
  lit("AuthClientMetadataDeviceType", auth.AuthClientMetadataDeviceType, AUTH_SOURCE);
  lit("AuthWebSocketTicketUse", auth.AuthWebSocketTicketUse, AUTH_SOURCE);
  struct("ServerAuthDescriptor", {
    source: AUTH_SOURCE,
    schema: auth.ServerAuthDescriptor,
    authored: [
      ["full", descriptor],
      [
        "minimal",
        {
          ...descriptor,
          bootstrapMethods: [],
          sessionMethods: [],
          serverUpdateScope: undefined,
        } as never,
      ],
      [
        "legacyNoUpdateScope",
        {
          policy: "loopback-browser",
          bootstrapMethods: ["one-time-token"],
          sessionMethods: ["browser-session-cookie"],
          sessionCookieName: " t3 ",
        },
      ],
    ],
    seed: 11,
    sampled: 3,
  });
  struct("AuthBrowserSessionRequest", {
    source: AUTH_SOURCE,
    schema: auth.AuthBrowserSessionRequest,
    authored: [["full", { credential: "  pairing-code  " }]],
  });
  struct("AuthBrowserSessionResult", {
    source: AUTH_SOURCE,
    schema: auth.AuthBrowserSessionResult,
    authored: [
      [
        "full",
        {
          authenticated: true,
          scopes: ["orchestration:read", "review:write"],
          permissions: ["orchestration:read", "settings:write", "future:scope"],
          sessionMethod: "dpop-access-token",
          expiresAt: ts,
        },
      ],
      [
        "legacy",
        {
          authenticated: true,
          scopes: ["orchestration:read"],
          sessionMethod: "browser-session-cookie",
          expiresAt: "2026-03-04T05:06:07Z",
        },
      ],
      [
        "offsetDate",
        {
          authenticated: true,
          scopes: [],
          sessionMethod: "browser-session-cookie",
          expiresAt: "2026-03-04T07:06:07+02:00",
        },
      ],
      [
        "notAuthenticated",
        {
          authenticated: false,
          scopes: [],
          sessionMethod: "browser-session-cookie",
          expiresAt: ts,
        },
      ],
    ],
    seed: 12,
    sampled: 3,
  });
  struct("AuthClientPresentationMetadata", {
    source: AUTH_SOURCE,
    schema: auth.AuthClientPresentationMetadata,
    authored: [
      [
        "full",
        {
          label: " Phone ",
          deviceType: "mobile",
          os: "iOS",
          osMajorVersion: 19,
          deviceModel: "iPhone",
          surface: "mobile",
          webDeployment: "hosted",
          browser: "Safari",
          appVersion: "1.2.3",
        },
      ],
      ["empty", {}],
    ],
    seed: 13,
    sampled: 3,
  });
  struct("AuthTokenExchangeRequest", {
    source: AUTH_SOURCE,
    schema: auth.AuthTokenExchangeRequest,
    authored: [
      [
        "bootstrap",
        {
          grant_type: auth.AuthTokenExchangeGrantType,
          subject_token: " tok ",
          subject_token_type: auth.AuthEnvironmentBootstrapTokenType,
          requested_token_type: auth.AuthAccessTokenType,
          scope: "orchestration:read orchestration:operate",
          client_label: "CLI",
          client_device_type: "desktop",
          client_os: "linux",
        },
      ],
      [
        "renewal",
        {
          grant_type: auth.AuthTokenExchangeGrantType,
          subject_token: "tok",
          subject_token_type: auth.AuthAccessTokenType,
          requested_token_type: auth.AuthAccessTokenType,
        },
      ],
    ],
  });
  struct("AuthAccessTokenResult", {
    source: AUTH_SOURCE,
    schema: auth.AuthAccessTokenResult,
    authored: [
      [
        "bearer",
        {
          access_token: "at",
          issued_token_type: auth.AuthAccessTokenType,
          token_type: "Bearer",
          expires_in: 3600,
          scope: "orchestration:read",
        },
      ],
      [
        "dpopFraction",
        {
          access_token: "at",
          issued_token_type: auth.AuthAccessTokenType,
          token_type: "DPoP",
          expires_in: 59.5,
          scope: "a b",
        },
      ],
    ],
  });
  struct("AuthWebSocketTicketResult", {
    source: AUTH_SOURCE,
    schema: auth.AuthWebSocketTicketResult,
    authored: [
      ["full", { ticket: "ticket-abc", expiresAt: ts }],
      ["padded", { ticket: "  ticket-abc  ", expiresAt: "2026-03-04T05:06:07.000+00:00" }],
    ],
  });
  struct("AuthWebSocketTicketParams", {
    source: AUTH_SOURCE,
    schema: auth.AuthWebSocketTicketParams,
    authored: [
      ["rpc", { use: "rpc" }],
      ["media", { use: "media" }],
    ],
  });
  struct("AuthSessionState", {
    source: AUTH_SOURCE,
    schema: auth.AuthSessionState,
    authored: [
      [
        "full",
        {
          authenticated: true,
          auth: descriptor,
          scopes: ["orchestration:read"],
          permissions: ["orchestration:read", "terminal:read"],
          sessionMethod: "bearer-access-token",
          sessionId: "sess-1",
          expiresAt: ts,
        },
      ],
      ["anonymous", { authenticated: false, auth: descriptor }],
    ],
    typed: new Set([auth.ServerAuthDescriptor]),
  });

  lit("DesktopBackendBootstrapDelivery", Schema.Literals(["fd3", "stdin"]), DESKTOP_MANAGER_SOURCE);
  JSON_STRING_WIRE.add(bootstrap.DesktopBackendBootstrap);
  struct("DesktopBackendBootstrap", {
    source: BOOTSTRAP_SOURCE,
    schema: bootstrap.DesktopBackendBootstrap,
    authored: [
      [
        "full",
        {
          mode: "desktop",
          noBrowser: true,
          port: 3773,
          t3Home: "/home/u/.t3",
          host: "127.0.0.1",
          desktopBootstrapToken: "tok",
          desktopBootstrapSecret: "sec",
          desktopReadinessSecret: "ready",
          shellEnvironmentPrepared: true,
          tailscaleServeEnabled: false,
          tailscaleServePort: 443,
          otlpTracesUrl: "http://127.0.0.1:4318/v1/traces",
          otlpMetricsUrl: "http://m",
          otlpLogsUrl: "http://l",
          desktopTelemetryFd: 3,
          desktopTelemetryControlFd: 4,
          desktopAppUpdate: true,
          desktopBrowserFd: 5,
          desktopBrowserControlFd: 6,
          resourceMonitorPath: " /tmp/monitor ",
        },
      ],
      [
        "wsl",
        {
          mode: "desktop",
          noBrowser: false,
          port: 1,
          host: "0.0.0.0",
          desktopBootstrapToken: "",
          tailscaleServeEnabled: true,
          tailscaleServePort: 65535,
        },
      ],
    ],
    seed: 21,
    sampled: 2,
  });

  lit(
    "ExecutionEnvironmentPlatformOs",
    environment.ExecutionEnvironmentPlatformOs,
    ENVIRONMENT_SOURCE,
  );
  lit(
    "ExecutionEnvironmentPlatformArch",
    environment.ExecutionEnvironmentPlatformArch,
    ENVIRONMENT_SOURCE,
  );
  lit("EnvironmentMachineKind", environment.EnvironmentMachineKind, ENVIRONMENT_SOURCE);
  lit("ThreadEnvMode", environment.ThreadEnvMode, ENVIRONMENT_SOURCE);
  lit("WorktreeSubmodules", environment.WorktreeSubmodules, ENVIRONMENT_SOURCE);
  lit("ServerSelfUpdateMethod", environment.ServerSelfUpdateMethod, ENVIRONMENT_SOURCE);
  lit("ServerSelfUpdateCapability", environment.ServerSelfUpdateCapability, ENVIRONMENT_SOURCE);
  struct("ExecutionEnvironmentPlatform", {
    source: ENVIRONMENT_SOURCE,
    schema: environment.ExecutionEnvironmentPlatform,
    authored: [
      ["full", { os: "darwin", arch: "arm64", machine: "mac-studio" }],
      ["futureMachine", { os: "linux", arch: "x64", machine: "quantum-rack" }],
      ["noMachine", { os: "windows", arch: "other" }],
    ],
  });
  schemas.ServerInstallation = {
    source: ENVIRONMENT_SOURCE,
    passthrough: {},
    samples: [
      ["npx", { kind: "npx" }],
      ["bunx", { kind: "bunx" }],
      ["npmGlobal", { kind: "npm-global", prefix: " /usr/local " }],
      ["npmGlobalEmpty", { kind: "npm-global", prefix: " " }],
      ["launcher", { kind: "t3-launcher", launcher: " /opt/t3/bin/t3 ", baseDir: "/opt/t3" }],
      ["launcherEmpty", { kind: "t3-launcher", launcher: "", baseDir: "/opt/t3" }],
      ["unknownKind", { kind: "brew" }],
      ["extraKey", { kind: "npx", prefix: "/x" }],
    ].map(([name, input]) =>
      sampleCase(environment.ServerInstallation, name as string, input as Json),
    ),
    mutations: [],
  };
  struct("ExecutionEnvironmentCapabilities", {
    source: ENVIRONMENT_SOURCE,
    schema: environment.ExecutionEnvironmentCapabilities,
    authored: [
      ["full", capabilities],
      ["empty", {}],
      ["legacy", { repositoryIdentity: true }],
    ],
    seed: 31,
    sampled: 3,
  });
  struct("ExecutionEnvironmentDescriptor", {
    source: ENVIRONMENT_SOURCE,
    schema: environment.ExecutionEnvironmentDescriptor,
    authored: [
      ["full", envDescriptor as never],
      [
        "minimal",
        {
          environmentId: " env ",
          label: "L",
          platform: { os: "unknown", arch: "other" },
          serverVersion: "1",
          capabilities: {},
        },
      ],
    ],
    typed: new Set([
      environment.ExecutionEnvironmentPlatform,
      environment.ExecutionEnvironmentCapabilities,
    ]),
  });
  struct("RepositoryIdentity", {
    source: ENVIRONMENT_SOURCE,
    schema: environment.RepositoryIdentity,
    authored: [
      [
        "full",
        {
          canonicalKey: "github.com/a/b",
          locator: {
            source: "git-remote",
            remoteName: "origin",
            remoteUrl: "git@github.com:a/b.git",
          },
          webUrl: "https://github.com/a/b",
          rootPath: "/w/b",
          displayName: "a/b",
          provider: "github",
          owner: "a",
          name: "b",
          origin: {
            canonicalKey: "github.com/up/b",
            remoteUrl: "https://github.com/up/b",
            displayName: "up/b",
          },
        },
      ],
      [
        "minimal",
        {
          canonicalKey: "k",
          locator: { source: "git-remote", remoteName: "upstream", remoteUrl: "u" },
        },
      ],
    ],
    passthrough: {},
    skipMutationKeys: ["locator", "origin"],
  });
  struct("ScopedProjectRef", {
    source: ENVIRONMENT_SOURCE,
    schema: environment.ScopedProjectRef,
    authored: [["full", { environmentId: "e", projectId: " p " }]],
  });
  struct("ScopedThreadRef", {
    source: ENVIRONMENT_SOURCE,
    schema: environment.ScopedThreadRef,
    authored: [["full", { environmentId: "e", threadId: "t" }]],
  });

  // ServerConfig: typed core plus opaque provider/settings/keybinding subtrees.
  const settingsDefaults = roundTrip(settings.ServerSettings, {});
  const serverSettings = settingsDefaults.ok ? settingsDefaults.output : null;
  const observability = {
    logsDirectoryPath: "/home/u/.t3/logs",
    localTracingEnabled: true,
    otlpTracesUrl: "http://127.0.0.1:4318/v1/traces",
    otlpTracesSource: "environment",
    otlpTracesVariable: "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
    otlpTracesEnabled: true,
    otlpMetricsEnabled: false,
    otlpLogsEnabled: false,
    relayTracingAllowed: true,
  };
  struct("ServerObservability", {
    source: SERVER_SOURCE,
    schema: server.ServerObservability,
    authored: [
      ["full", observability],
      [
        "legacy",
        {
          logsDirectoryPath: " /l ",
          localTracingEnabled: false,
          otlpTracesEnabled: false,
          otlpMetricsEnabled: false,
        },
      ],
    ],
  });
  const serverConfig = {
    environment: envDescriptor,
    auth: descriptor,
    cwd: "/home/u/project",
    hostname: "studio.local",
    keybindingsConfigPath: "/home/u/.t3/keybindings.json",
    keybindings: [],
    issues: [],
    providers: [],
    availableEditors: ["cursor", "vscode"],
    remoteOpenTargets: [],
    directEndpoints: [],
    observability,
    settings: serverSettings,
    shellResumeCompletionMarker: true,
    shellThreadFamilies: true,
    threadLinkMetadata: true,
    shellOlderSettled: true,
    shellRevealInFileManager: true,
    threadResumeCompletionMarker: true,
    threadSnapshotPagination: true,
    threadFind: true,
    threadFindProgressive: true,
    secretProviderSettings: true,
    secretReferences: true,
    secretRequestReferences: true,
    scratchWorkspaceRoot: "/home/u/.t3/scratch",
    newProjectsRoot: "/home/u/code",
    serverTime: ts,
  };
  struct("ServerConfig", {
    source: SERVER_SOURCE,
    schema: server.ServerConfig,
    authored: [
      ["core", serverConfig as never],
      [
        "minimal",
        {
          ...serverConfig,
          hostname: undefined,
          remoteOpenTargets: undefined,
          directEndpoints: undefined,
          shellResumeCompletionMarker: undefined,
          shellThreadFamilies: undefined,
          threadLinkMetadata: undefined,
          shellOlderSettled: undefined,
          shellRevealInFileManager: undefined,
          threadResumeCompletionMarker: undefined,
          threadSnapshotPagination: undefined,
          threadFind: undefined,
          threadFindProgressive: undefined,
          secretProviderSettings: undefined,
          secretReferences: undefined,
          secretRequestReferences: undefined,
          scratchWorkspaceRoot: undefined,
          newProjectsRoot: undefined,
          serverTime: undefined,
        } as never,
      ],
    ],
    typed: new Set([
      environment.ExecutionEnvironmentDescriptor,
      auth.ServerAuthDescriptor,
      server.ServerObservability,
    ]),
    passthrough: {
      keybindings: "array",
      issues: "array",
      providers: "array",
      remoteOpenTargets: "array",
      directEndpoints: "array",
      settings: "object",
      managedPolicy: "object",
      featureFlags: "object",
      lastEventLoopStall: "object",
      environmentThemes: "array",
      usageLimitSources: "value",
      hostPressure: "object",
    },
    mutateBases: [0],
  });

  const editor = await repoModule(EDITOR_SOURCE);
  lit("EditorId", editor.EditorId, EDITOR_SOURCE);

  const scopes: string[] = [...auth.AuthEnvironmentScope.literals];
  const scopeSets: string[][] = [
    [],
    ["orchestration:read"],
    ["orchestration:operate"],
    ["terminal:operate"],
    ["review:write"],
    ["relay:write", "access:read"],
    ["orchestration:read", "orchestration:operate", "terminal:operate"],
    scopes,
  ];
  const functions = {
    authScopeResponse: scopeSets.map((set) =>
      fnCase("authScopeResponse", set, auth.authScopeResponse(set)),
    ),
    authScopeRequiredResponse: scopes.map((scope) =>
      fnCase("authScopeRequiredResponse", scope, auth.authScopeRequiredResponse(scope)),
    ),
    sessionGrantsScope: [] as unknown[],
    sessionHasLegacyPermissions: [] as unknown[],
    AuthStandardClientScopes: wire(auth.AuthStandardClientScopes),
    AuthAdministrativeClientScopes: wire(auth.AuthAdministrativeClientScopes),
  };
  const sessions: Json[] = [
    { authenticated: false, scopes },
    { authenticated: true },
    { authenticated: true, scopes: ["orchestration:read"] },
    { authenticated: true, scopes: ["orchestration:operate"] },
    {
      authenticated: true,
      scopes: ["orchestration:operate"],
      auth: { serverUpdateScope: "environment:maintain" },
    },
    { authenticated: true, scopes: ["terminal:operate"] },
    { authenticated: true, scopes: ["orchestration:read"], permissions: [] },
    { authenticated: true, permissions: ["orchestration:read", "orchestration:operate"] },
    {
      authenticated: true,
      permissions: ["orchestration:read", "terminal:operate", "review:write"],
    },
    { authenticated: true, permissions: ["filesystem:read"] },
    { authenticated: true, permissions: scopes },
  ];
  for (const session of sessions) {
    functions.sessionHasLegacyPermissions.push(
      fnCase("sessionHasLegacyPermissions", session, auth.sessionHasLegacyPermissions(session)),
    );
    for (const scope of scopes) {
      functions.sessionGrantsScope.push(
        fnCase(
          "sessionGrantsScope",
          { session, scope },
          auth.sessionGrantsScope(session as never, scope),
        ),
      );
    }
  }

  const guarded = permissions.CLIENT_GUARDED_RPC_SCOPES as Record<string, unknown>;
  const rpcMethods = Object.keys(guarded).sort();
  const probeMethods = [...rpcMethods, "server.getConfig", "unknown.method", ""];
  const permissionsFixture = {
    source: PERMISSIONS_SOURCE,
    CLIENT_GUARDED_RPC_SCOPES: wire(guarded),
    clientRpcRequiredScopes: [...new Set(probeMethods)].map((method) =>
      fnCase("clientRpcRequiredScopes", method, permissions.clientRpcRequiredScopes(method)),
    ),
  };

  const sources = [
    BASE_SOURCE,
    AUTH_SOURCE,
    BOOTSTRAP_SOURCE,
    DESKTOP_MANAGER_SOURCE,
    ENVIRONMENT_SOURCE,
    SERVER_SOURCE,
    SETTINGS_SOURCE,
    PERMISSIONS_SOURCE,
    EDITOR_SOURCE,
  ];
  const fixture = {
    ...header(sources),
    notes: [
      "samples: decode input with the schema's JSON codec, then encode; ok=false means decode or encode failed. Compare output byte-for-byte (key order included).",
      "mutations: copy samples[base].input, then remove `key` (omit) or set it to `set`. When ok, the expected output is samples[base].output with outputSet keys replaced/added and outputOmit keys removed; compare order-insensitively.",
      "passthrough lists fields the Rust port may keep as opaque JSON (object = JSON object, array = JSON array, value = any JSON). Their nested contents are canonical in every sample.",
      "literals list a literal union's members; their samples include the members and rejected look-alikes.",
      "functions hold { name, args, output } vectors for pure helpers; output is the JSON view of the TS return value.",
      "serverSettingsDefaults is ServerSettings decoded from {} and encoded: the settings subset server.getConfig sends when nothing is configured.",
      "Regenerate with: node rust/scripts/export-wave1b-goldens.ts auth",
    ],
    forwardCompat,
    schemas,
    functions,
    permissions: permissionsFixture,
    serverSettingsDefaults: serverSettings,
  };
  console.log(`auth_server: ${countCases(fixture)} cases`);
  writeGolden("contracts/auth_server.json", fixture);
}

// contracts/orchestration_v2.json

const V2_SOURCE = "packages/contracts/src/orchestrationV2.ts";
const PROJECT_SOURCE = "packages/contracts/src/orchestrationProject.ts";

if (wants("v2")) {
  const v2 = await repoModule(V2_SOURCE);
  const project = await repoModule(PROJECT_SOURCE);
  const typed = new Set<unknown>([
    project.OrchestrationProjectShell,
    v2.OrchestrationV2ThreadShell,
    v2.OrchestrationV2OlderSettledThreads,
    v2.OrchestrationV2OlderSettledCount,
    v2.OrchestrationV2AppThread,
    v2.OrchestrationV2Run,
    v2.OrchestrationV2ProviderTurn,
    v2.OrchestrationV2ConversationMessage,
    v2.OrchestrationV2Checkpoint,
    v2.OrchestrationV2CheckpointFileSummary,
    v2.OrchestrationV2CheckpointFileTotals,
    v2.OrchestrationV2TurnItem,
    v2.OrchestrationV2ThreadProjection,
  ]);
  const schemas: Record<string, unknown> = {};
  const struct = (
    name: string,
    options: Omit<Parameters<typeof structVectors>[0], "source"> & { source?: string },
  ) => {
    schemas[name] = structVectors({ source: V2_SOURCE, typed, ...options });
  };
  // Sample each field on its own when the whole struct defeats the sampler; keep the result only
  // if the composed object round-trips unchanged.
  const compose = (schema: any, seed: number, overrides: JsonObject = {}): JsonObject => {
    const out: JsonObject = {};
    Object.entries(schema.fields as Record<string, unknown>).forEach(([key, field], index) => {
      if (key in overrides) {
        out[key] = overrides[key]!;
        return;
      }
      const value = sampleSchema(Schema.Struct({ [key]: field }), seed + index, 1, 2)[0];
      if (isObject(value) && key in value) out[key] = value[key]!;
    });
    const first = roundTrip(schema, out);
    if (!first.ok || !isObject(first.output))
      throw new Error(`composed sample for seed ${seed} does not decode`);
    // Decoding defaults may add keys; the canonical sample is the first round-trip's output.
    const canonical = first.output;
    const check = roundTrip(schema, canonical);
    if (!check.ok || JSON.stringify(check.output) !== JSON.stringify(canonical)) {
      if (process.env.DEBUG_ROUNDTRIP) {
        console.error(JSON.stringify(out).slice(0, 3000));
        console.error(check.ok ? JSON.stringify(check.output).slice(0, 3000) : "decode failed");
      }
      throw new Error(`composed sample for seed ${seed} does not round-trip`);
    }
    return canonical;
  };
  const okInputs = (name: string, count: number) =>
    (schemas[name] as SchemaVectors).samples
      .filter((entry) => entry.ok)
      .map((entry) => entry.input)
      .slice(0, count);
  const one = (schema: unknown, seed: number, size = 3) => {
    const sample = sampleSchema(schema, seed, 1, size)[0];
    if (sample === undefined) throw new Error(`no sample for seed ${seed}`);
    return sample as JsonObject;
  };

  struct("OrchestrationProjectShell", {
    source: PROJECT_SOURCE,
    schema: project.OrchestrationProjectShell,
    seed: 101,
    sampled: 4,
  });
  struct("OrchestrationV2CheckpointFileSummary", {
    schema: v2.OrchestrationV2CheckpointFileSummary,
    seed: 102,
    sampled: 3,
  });
  struct("OrchestrationV2Checkpoint", {
    schema: v2.OrchestrationV2Checkpoint,
    seed: 103,
    sampled: 4,
  });
  struct("OrchestrationV2ConversationMessage", {
    schema: v2.OrchestrationV2ConversationMessage,
    seed: 104,
    sampled: 4,
  });
  struct("OrchestrationV2ProviderTurn", {
    schema: v2.OrchestrationV2ProviderTurn,
    seed: 105,
    sampled: 4,
  });
  struct("OrchestrationV2Run", { schema: v2.OrchestrationV2Run, seed: 106, sampled: 4 });
  struct("OrchestrationV2AppThread", {
    schema: v2.OrchestrationV2AppThread,
    seed: 107,
    sampled: 4,
  });
  struct("OrchestrationV2ThreadShell", {
    schema: v2.OrchestrationV2ThreadShell,
    authored: [
      ["composedA", compose(v2.OrchestrationV2ThreadShell, 1080)],
      ["composedB", compose(v2.OrchestrationV2ThreadShell, 1180)],
      ["composedC", compose(v2.OrchestrationV2ThreadShell, 1280)],
    ],
  });
  struct("OrchestrationV2OlderSettledThreads", {
    schema: v2.OrchestrationV2OlderSettledThreads,
    seed: 109,
    sampled: 2,
  });

  const shells = okInputs("OrchestrationV2ThreadShell", 3);
  const projects = okInputs("OrchestrationProjectShell", 2);
  const older = one(v2.OrchestrationV2OlderSettledThreads, 112, 2);
  struct("OrchestrationV2ShellSnapshot", {
    schema: v2.OrchestrationV2ShellSnapshot,
    authored: [
      [
        "full",
        {
          schemaVersion: 1,
          snapshotSequence: 42,
          threads: shells.slice(0, 2),
          archivedThreads: shells.slice(2),
          projects,
          olderSettled: older,
        },
      ],
      [
        "empty",
        { schemaVersion: 1, snapshotSequence: 0, threads: [], archivedThreads: [], projects: [] },
      ],
    ],
    mutateBases: [0],
  });

  // The whole projection defeats the sampler (attachment id patterns); compose it field by field.
  const projectionFields = v2.OrchestrationV2ThreadProjection.fields as Record<string, any>;
  const typedArrays: Record<string, string> = {
    runs: "OrchestrationV2Run",
    providerTurns: "OrchestrationV2ProviderTurn",
    messages: "OrchestrationV2ConversationMessage",
    checkpoints: "OrchestrationV2Checkpoint",
  };
  const overrides: JsonObject = { thread: okInputs("OrchestrationV2AppThread", 1)[0]! };
  for (const [key, name] of Object.entries(typedArrays)) overrides[key] = okInputs(name, 2);
  Object.entries(projectionFields).forEach(([key, field], index) => {
    if (key in overrides || field.value === undefined) return;
    overrides[key] = sampleSchema(field.value, 1130 + index, 2, 2);
  });
  overrides.turnItems = [];
  const projection = compose(v2.OrchestrationV2ThreadProjection, 1130, overrides);
  struct("OrchestrationV2ThreadProjection", {
    schema: v2.OrchestrationV2ThreadProjection,
    authored: [["sampled", projection]],
    mutateBases: [0],
  });
  struct("OrchestrationV2ThreadDetailSnapshot", {
    schema: v2.OrchestrationV2ThreadDetailSnapshot,
    authored: [
      ["complete", { snapshotSequence: 9, projection }],
      [
        "bounded",
        {
          snapshotSequence: 9,
          projection,
          historyCursor: "cursor-1",
          hasMoreHistory: true,
          latestLocalTurnOrdinal: 3,
        },
      ],
      [
        "nullCursor",
        {
          snapshotSequence: 9,
          projection,
          historyCursor: null,
          hasMoreHistory: false,
          latestLocalTurnOrdinal: null,
        },
      ],
    ],
    mutateBases: [1],
  });

  const turnItems = unionVectors({
    source: V2_SOURCE,
    schema: v2.OrchestrationV2TurnItem,
    tagKey: "type",
    typedTags: ["user_message", "assistant_message", "reasoning", "checkpoint", "error"],
    seed: 200,
    perVariant: 2,
    size: 3,
    typed,
  });
  const commands = unionVectors({
    source: V2_SOURCE,
    schema: v2.OrchestrationV2Command,
    tagKey: "type",
    typedTags: [
      "thread.create",
      "thread.archive",
      "thread.unarchive",
      "thread.delete",
      "message.dispatch",
      "run.interrupt",
    ],
    seed: 300,
    perVariant: 1,
    size: 3,
    typed,
  });
  const events = unionVectors({
    source: V2_SOURCE,
    schema: v2.OrchestrationV2DomainEvent,
    tagKey: "type",
    typedTags: [
      "thread.created",
      "thread.archived",
      "run.created",
      "run.updated",
      "message.updated",
      "provider-turn.updated",
      "turn-item.updated",
      "checkpoint.captured",
    ],
    seed: 400,
    perVariant: 1,
    size: 3,
    typed,
  });

  // A projection whose turnItems hold every typed TurnItem variant plus one opaque variant.
  const projectionItems = turnItems.samples
    .filter((entry) => entry.ok && isObject(entry.input))
    .filter(
      (entry, index, all) =>
        all.findIndex(
          (other) => (other.input as JsonObject).type === (entry.input as JsonObject).type,
        ) === index,
    )
    .slice(0, 6)
    .map((entry) => entry.input);
  (schemas.OrchestrationV2ThreadProjection as SchemaVectors).samples.push(
    sampleCase(v2.OrchestrationV2ThreadProjection, "withTurnItems", {
      ...projection,
      turnItems: projectionItems,
    }),
  );

  const fixture = {
    ...header([V2_SOURCE, PROJECT_SOURCE, BASE_SOURCE]),
    notes: [
      "Same case format as contracts/auth_server.json: samples compare byte-for-byte, mutations patch samples[base] and compare order-insensitively.",
      "unions: samples cover every TS member (sampled per member with fixed seeds). typedTags are the variants the Rust port types field-by-field; every other tag in `tags` is a known variant the port may keep as an opaque JSON object that re-encodes byte-identically.",
      "passthroughByTag lists, per typed tag, fields the port may keep as opaque JSON.",
      "Strings are sampled by effect/Arbitrary; samples with lone UTF-16 surrogates are dropped because serde_json cannot hold them.",
      "Regenerate with: node rust/scripts/export-wave1b-goldens.ts v2",
    ],
    schemas,
    unions: {
      OrchestrationV2TurnItem: turnItems,
      OrchestrationV2Command: commands,
      OrchestrationV2DomainEvent: events,
    },
  };
  console.log(`orchestration_v2: ${countCases(fixture)} cases`);
  writeGolden("contracts/orchestration_v2.json", fixture);
}

// wire/rpc_v4.json: real frames from effect/rpc with RpcSerialization.layerJson, plus core HTTP
// payloads from environmentHttp.ts.

const ENV_HTTP_SOURCE = "packages/contracts/src/environmentHttp.ts";
const READINESS_SOURCE = "packages/shared/src/desktopReadinessProof.ts";
const HTTP_ROUTE_SOURCE = "apps/server/src/http.ts";
const RPC_SOURCES = [
  "node_modules/.pnpm/effect@4.2.0_patch_hash=15c9b2ba13f36064f7632ed935b162b6be2d9ac11b85ad81bcd5cef3b667e8ca/node_modules/effect/src/rpc/RpcMessage.ts",
  "node_modules/.pnpm/effect@4.2.0_patch_hash=15c9b2ba13f36064f7632ed935b162b6be2d9ac11b85ad81bcd5cef3b667e8ca/node_modules/effect/src/rpc/RpcSerialization.ts",
  "packages/client-runtime/src/rpc/session.ts",
];

if (wants("rpc")) {
  const Rpc = await fromServer("effect/rpc/Rpc");
  const RpcGroup = await fromServer("effect/rpc/RpcGroup");
  const RpcServer = await fromServer("effect/rpc/RpcServer");
  const RpcClient = await fromServer("effect/rpc/RpcClient");
  const RpcSerialization = await fromServer("effect/rpc/RpcSerialization");
  const HttpServer = await fromServer("effect/http/HttpServer");
  const Socket = await fromServer("effect/socket/Socket");
  const Stream = await fromServer("effect/Stream");
  const DateTime = await fromServer("effect/DateTime");
  const Fiber = await fromServer("effect/Fiber");
  const NodeHttpServer = await fromServer("@effect/platform-node/NodeHttpServer");
  const NodeHttp = await import("node:http");

  class Boom extends Schema.TaggedError()("Boom", { reason: Schema.String, code: Schema.Number }) {}
  const Group = RpcGroup.make(
    Rpc.make("echo", {
      payload: { text: Schema.String, at: Schema.DateTimeUtc },
      success: Schema.Struct({
        text: Schema.String,
        at: Schema.DateTimeUtc,
        length: Schema.Number,
      }),
    }),
    Rpc.make("fail", { payload: { reason: Schema.String }, error: Boom }),
    Rpc.make("dieString", {}),
    Rpc.make("dieObject", {}),
    Rpc.make("count", { payload: { n: Schema.Number }, success: Schema.Number, stream: true }),
    Rpc.make("countFail", {
      payload: { n: Schema.Number },
      success: Schema.Number,
      error: Boom,
      stream: true,
    }),
    Rpc.make("never", {}),
    Rpc.make("unit", {}),
  );
  const handlers = Group.toLayer({
    echo: ({ text, at }: { text: string; at: unknown }) =>
      Effect.succeed({ text, at, length: text.length }),
    fail: ({ reason }: { reason: string }) => Effect.fail(new Boom({ reason, code: 7 })),
    dieString: () => Effect.die("kaput"),
    dieObject: () => Effect.die({ message: "kaput", detail: [1, 2] }),
    count: ({ n }: { n: number }) => Stream.range(1, n),
    countFail: ({ n }: { n: number }) =>
      Stream.range(1, n).pipe(Stream.concat(Stream.fail(new Boom({ reason: "late", code: 9 })))),
    never: () => Effect.never,
    unit: () => Effect.void,
  });

  type Frame = Json;
  const parse = (data: string): Frame => JSON.parse(data) as Frame;
  // Tracing ids are random per run and fiber ids count every fiber the process started before;
  // pin both so the fixture stays byte-stable.
  const pinTrace = (frame: string) =>
    frame
      .replace(/"traceId":"[0-9a-f]+"/g, '"traceId":"<traceId>"')
      .replace(/"spanId":"[0-9a-f]+"/g, '"spanId":"<spanId>"')
      .replace(/"fiberId":\d+/g, '"fiberId":1');

  const result = await Effect.runPromise(
    Effect.scoped(
      Effect.gen(function* () {
        const httpEffect = yield* RpcServer.toHttpEffectWebsocket(Group);
        yield* HttpServer.serveEffect(httpEffect);
        const server = yield* HttpServer.HttpServer;
        const address = server.address as { port: number };
        const url = `ws://127.0.0.1:${address.port}/`;

        // Raw scripts: send frames, collect every server frame until a terminal one or a quiet gap.
        const script = (
          frames: ReadonlyArray<string>,
          options: { ackChunks?: boolean; quietMs?: number; interruptAfter?: number } = {},
        ) =>
          Effect.promise(
            () =>
              new Promise<{ sent: string[]; received: string[] }>((resolve) => {
                const socket = new WebSocket(url);
                const sent: string[] = [];
                const received: string[] = [];
                let timer: ReturnType<typeof setTimeout> | undefined;
                const finish = () => {
                  socket.close();
                  resolve({ sent, received });
                };
                const arm = () => {
                  if (timer) clearTimeout(timer);
                  timer = setTimeout(finish, options.quietMs ?? 300);
                };
                const send = (frame: string) => {
                  sent.push(frame);
                  socket.send(frame);
                };
                socket.addEventListener("open", () => {
                  for (const frame of frames) send(frame);
                  if (options.interruptAfter !== undefined) {
                    setTimeout(
                      () => send('{"_tag":"Interrupt","requestId":"9"}'),
                      options.interruptAfter,
                    );
                  }
                  arm();
                });
                socket.addEventListener("message", (event) => {
                  const data = String(event.data);
                  received.push(pinTrace(data));
                  const frame = parse(data) as JsonObject;
                  if (options.ackChunks && frame._tag === "Chunk") {
                    send(JSON.stringify({ _tag: "Ack", requestId: frame.requestId }));
                  }
                  arm();
                });
              }),
          );

        const at = "2026-03-04T05:06:07.890Z";
        const scripts: Record<
          string,
          { frames: string[]; options?: Parameters<typeof script>[1] }
        > = {
          ping: { frames: ['{"_tag":"Ping"}'] },
          echo: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "1",
                tag: "echo",
                payload: { text: "héllo 😀", at },
                headers: [],
              }),
            ],
          },
          echoNumericId: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: 2,
                tag: "echo",
                payload: { text: "", at: "2026-03-04T07:06:07+02:00" },
                headers: [["x-a", "b"]],
              }),
            ],
          },
          echoBigId: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "18446744073709551615",
                tag: "echo",
                payload: { text: "x", at },
                headers: [],
              }),
            ],
          },
          echoBatchArray: {
            frames: [
              JSON.stringify([
                { _tag: "Request", id: "3", tag: "echo", payload: { text: "a", at }, headers: [] },
                { _tag: "Ping" },
              ]),
            ],
          },
          echoInvalidPayload: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "4",
                tag: "echo",
                payload: { text: 1 },
                headers: [],
              }),
            ],
          },
          fail: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "5",
                tag: "fail",
                payload: { reason: "nope" },
                headers: [],
              }),
            ],
          },
          dieString: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "6",
                tag: "dieString",
                payload: null,
                headers: [],
              }),
            ],
          },
          dieObject: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "7",
                tag: "dieObject",
                payload: null,
                headers: [],
              }),
            ],
          },
          stream: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "8",
                tag: "count",
                payload: { n: 3 },
                headers: [],
              }),
            ],
            options: { ackChunks: true },
          },
          streamEmpty: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "10",
                tag: "count",
                payload: { n: 0 },
                headers: [],
              }),
            ],
            options: { ackChunks: true },
          },
          streamFail: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "11",
                tag: "countFail",
                payload: { n: 2 },
                headers: [],
              }),
            ],
            options: { ackChunks: true },
          },
          interrupt: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "9",
                tag: "never",
                payload: null,
                headers: [],
              }),
            ],
            options: { interruptAfter: 100 },
          },
          unit: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "12",
                tag: "unit",
                payload: null,
                headers: [],
              }),
            ],
          },
          discard: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "13",
                tag: "unit",
                payload: null,
                headers: [],
                discard: true,
              }),
            ],
          },
          notification: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "14",
                tag: "unit",
                payload: null,
                headers: [],
                isNotification: true,
              }),
            ],
          },
          unknownTag: {
            frames: [
              JSON.stringify({ _tag: "Request", id: "15", tag: "nope", payload: {}, headers: [] }),
            ],
          },
          traced: {
            frames: [
              JSON.stringify({
                _tag: "Request",
                id: "16",
                tag: "unit",
                payload: null,
                headers: [],
                traceId: "0af7651916cd43dd8448eb211c80319c",
                spanId: "b7ad6b7169203331",
                sampled: true,
              }),
            ],
          },
          voidWithObjectPayload: {
            frames: [
              JSON.stringify({ _tag: "Request", id: "17", tag: "unit", payload: {}, headers: [] }),
            ],
          },
          eof: { frames: ['{"_tag":"Eof"}'] },
          malformed: { frames: ["not json"] },
          unknownEnvelope: { frames: ['{"_tag":"Hello"}'] },
        };
        const raw: Record<string, unknown> = {};
        for (const [name, entry] of Object.entries(scripts)) {
          const { sent, received } = yield* script(entry.frames, entry.options);
          raw[name] = { sent, received };
        }

        // The real client: record every frame it writes and reads through a wrapped constructor.
        const clientSent: string[] = [];
        const clientReceived: string[] = [];
        const ctor = (target: string, protocols?: unknown) => {
          const socket = new WebSocket(target, protocols as never);
          const send = socket.send.bind(socket);
          socket.send = (data: never) => {
            clientSent.push(pinTrace(String(data)));
            send(data);
          };
          socket.addEventListener("message", (event) =>
            clientReceived.push(pinTrace(String(event.data))),
          );
          return socket;
        };
        const clientLayer = RpcClient.layerProtocolSocket().pipe(
          Layer.provide(Socket.layerWebSocket(url)),
          Layer.provide(Layer.succeed(Socket.WebSocketConstructor, ctor)),
          Layer.provide(RpcSerialization.layerJson),
        );
        yield* Effect.gen(function* () {
          const client = yield* RpcClient.make(Group, { disableTracing: true });
          const atValue = DateTime.makeUnsafe(at);
          yield* client.echo({ text: "from client", at: atValue });
          yield* client.fail({ reason: "client" }).pipe(Effect.ignore);
          yield* Stream.runCollect(client.count({ n: 2 }));
          const fiber = yield* client.never().pipe(Effect.forkChild);
          yield* Effect.sleep("100 millis");
          yield* Fiber.interrupt(fiber);
          yield* Effect.sleep("100 millis");
        }).pipe(Effect.provide(clientLayer), Effect.scoped);
        return { raw, client: { sent: clientSent, received: clientReceived } };
      }).pipe(
        Effect.provide(
          NodeHttpServer.layer(() => NodeHttp.createServer(), { port: 0, host: "127.0.0.1" }),
        ),
        Effect.provide(handlers),
        Effect.provide(RpcSerialization.layerJson),
      ),
    ),
  );

  // Decode/encode vectors for the envelope codec: every recorded frame must parse and re-encode
  // byte-identically (JSON.stringify of the parsed message is what layerJson writes).
  const allFrames = new Set<string>();
  const collect = (frames: unknown) => {
    for (const frame of frames as string[]) allFrames.add(frame);
  };
  for (const entry of Object.values(
    result.raw as Record<string, { sent: string[]; received: string[] }>,
  )) {
    collect(entry.sent);
    collect(entry.received);
  }
  collect(result.client.sent);
  collect(result.client.received);
  const envelopeCases = [...allFrames]
    .filter((frame) => {
      try {
        JSON.parse(frame);
        return true;
      } catch {
        return false;
      }
    })
    .map((frame) => {
      const parsed = JSON.parse(frame);
      const messages = Array.isArray(parsed) ? parsed : [parsed];
      return {
        frame,
        messages: wire(messages),
        reencoded: messages.map((message) => JSON.stringify(message)),
      };
    });

  // HTTP: core environmentHttp.ts payloads.
  const envHttp = await repoModule(ENV_HTTP_SOURCE);
  const readiness = await repoModule(READINESS_SOURCE);
  const errorSchemas: Record<string, unknown> = {};
  const traceId = "trace-1";
  const authoredErrors: Record<string, Json[]> = {
    EnvironmentRequestInvalidError: [
      {
        _tag: "EnvironmentRequestInvalidError",
        code: "invalid_request",
        reason: "invalid_scope",
        traceId,
      },
    ],
    EnvironmentAuthInvalidError: [
      {
        _tag: "EnvironmentAuthInvalidError",
        code: "auth_invalid",
        reason: "invalid_credential",
        dpopFailureReason: "invalid_proof",
        traceId,
      },
      {
        _tag: "EnvironmentAuthInvalidError",
        code: "auth_invalid",
        reason: "missing_credential",
        traceId: "  t  ",
      },
    ],
    EnvironmentScopeRequiredError: [],
    EnvironmentConnectApprovalPendingError: [],
    EnvironmentOperationForbiddenError: [],
    EnvironmentInternalError: [
      {
        _tag: "EnvironmentInternalError",
        code: "internal_error",
        reason: "websocket_ticket_issuance_failed",
        traceId,
      },
    ],
    EnvironmentResourceNotFoundError: [],
  };
  for (const [name, authored] of Object.entries(authoredErrors)) {
    const schema = envHttp[name];
    const sampled = sampleSchema(schema, 500 + Object.keys(errorSchemas).length, 3, 2);
    errorSchemas[name] = structVectors({
      source: ENV_HTTP_SOURCE,
      schema,
      authored: [
        ...authored.map((input, index) => [`authored${index}`, input] as [string, Json]),
        ...sampled.map((input, index) => [`sample${index}`, input] as [string, Json]),
      ],
      passthrough: {},
    });
  }
  const literalNames = [
    "EnvironmentRequestInvalidReason",
    "EnvironmentAuthInvalidReason",
    "EnvironmentOperationForbiddenReason",
    "EnvironmentInternalErrorReason",
  ];
  const literals = Object.fromEntries(
    literalNames.map((name) => [name, literalVectors(ENV_HTTP_SOURCE, envHttp[name])]),
  );
  const queries = Object.fromEntries(
    [
      "EnvironmentOrchestrationShellSnapshotQuery",
      "EnvironmentOrchestrationThreadBoundedSnapshotQuery",
      "EnvironmentOrchestrationThreadHistoryQuery",
    ].map((name, index) => {
      const schema = envHttp[name];
      return [
        name,
        structVectors({ source: ENV_HTTP_SOURCE, schema, seed: 600 + index, sampled: 4, size: 2 }),
      ];
    }),
  );
  const challenges: Json[] = [
    "",
    "abc",
    "x".repeat(128),
    "x".repeat(129),
    "😀".repeat(64),
    "😀".repeat(65),
    null,
  ];
  const readinessCases = [true, false].flatMap((secretPresent) =>
    challenges.map((challenge) => ({
      secretPresent,
      challenge,
      // Mirrors layerDesktopReadinessProofRoute: 404 unless a secret exists and the challenge is 1..=MAX UTF-16 units.
      status:
        !secretPresent ||
        !challenge ||
        (challenge as string).length > readiness.DESKTOP_READINESS_CHALLENGE_MAX_LENGTH
          ? 404
          : 200,
    })),
  );
  const routeSource = NodeFS.readFileSync(NodePath.join(ROOT, ENV_HTTP_SOURCE), "utf8");
  // Paths are literals or module-level string constants (WEBHOOK_PATH).
  const pathConstants = new Map(
    [...routeSource.matchAll(/^const (\w+) = "([^"]+)";$/gm)].map(([, name, value]) => [name!, value!]),
  );
  const routes = [
    ...routeSource.matchAll(
      /HttpApiEndpoint\.(get|post|put|patch|delete)\("(\w+)", (?:"([^"]+)"|(\w+))/g,
    ),
  ].map(([, method, name, literal, constant]) => {
    const path = literal ?? pathConstants.get(constant!);
    if (path === undefined) throw new Error(`route ${name}: unresolved path constant ${constant}`);
    return { name, method: method!.toUpperCase(), path };
  });

  const fixture = {
    ...header([...RPC_SOURCES, ENV_HTTP_SOURCE, READINESS_SOURCE, HTTP_ROUTE_SOURCE]),
    notes: [
      "raw: scripted frames sent by a raw WebSocket to a real RpcServer.toHttpEffectWebsocket with RpcSerialization.layerJson, and every frame the server answered, in order.",
      "client: frames the real RpcClient.layerProtocolSocket wrote (sent) and read (received) for echo, fail, a 2-chunk stream and an interrupted call. traceId/spanId are pinned to placeholders and every Interrupt fiberId to 1 (the real value counts fibers the process started).",
      "envelopes: every distinct parseable frame. A frame is one JSON message or an array batch; reencoded is JSON.stringify of each message, which is what layerJson writes.",
      "http.errors/queries use the case format of contracts/auth_server.json. http.readiness mirrors the desktop readiness route's 404/200 decision; challenge length counts UTF-16 units.",
      "Regenerate with: node rust/scripts/export-wave1b-goldens.ts rpc",
    ],
    constants: {
      DESKTOP_READINESS_PROOF_PATH: readiness.DESKTOP_READINESS_PROOF_PATH,
      DESKTOP_READINESS_CHALLENGE_PARAM: readiness.DESKTOP_READINESS_CHALLENGE_PARAM,
      DESKTOP_READINESS_CHALLENGE_MAX_LENGTH: readiness.DESKTOP_READINESS_CHALLENGE_MAX_LENGTH,
    },
    raw: result.raw,
    client: result.client,
    envelopes: envelopeCases,
    http: { routes, errors: errorSchemas, literals, queries, readiness: readinessCases },
  };
  console.log(`rpc_v4: ${envelopeCases.length} envelopes, ${countCases(fixture)} cases`);
  writeGolden("wire/rpc_v4.json", fixture);
}

// sqlite/migrations_sql.json, sqlite/wave1b_queries.json, sqlite/wave1b_queries.sqlite

const MIGRATIONS_SOURCE = "apps/server/src/persistence/Migrations.ts";
const SQLITE_SOURCE = "apps/server/src/persistence/Sqlite.ts";
const PROJECT_STORE_SOURCE = "apps/server/src/orchestration-v2/ProjectStore.ts";
const PROJECTION_STORE_SOURCE = "apps/server/src/orchestration-v2/ProjectionStore.ts";
const APPLICATION_EVENT_SOURCE = "packages/contracts/src/applicationEvent.ts";

if (wants("sqlite")) {
  const Statement = await fromServer("effect/sql/Statement");
  const SqlClient = await fromServer("effect/sql/SqlClient");
  const Digest = await fromServer("effect/crypto/Digest");
  const NodeSqliteClient = await repoModule("packages/shared/src/nodeSqliteClient.ts");
  const Migrations = await repoModule(MIGRATIONS_SOURCE);
  const manifest = Migrations.migrationManifest as ReadonlyArray<readonly [number, string]>;
  const reference = JSON.parse(
    NodeFS.readFileSync(NodePath.join(GOLDEN, "sqlite/schema_reference.json"), "utf8"),
  ) as { schema: Array<{ type: string; name: string; tblName: string; sql: string | null }> };
  const encodeParam = (value: unknown): Json => {
    if (value instanceof Uint8Array) return { $bytesBase64: Buffer.from(value).toString("base64") };
    if (typeof value === "bigint") return { $bigint: value.toString() };
    return wire(value);
  };

  // 1. Record every statement each real migration module executes on a fresh database.
  const tempDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-golden-wave1b-"));
  try {
    const recordPath = NodePath.join(tempDir, "record.sqlite");
    const recorded: Array<{
      id: number;
      name: string;
      statements: Array<{ sql: string; params: Json[] }>;
    }> = [];
    let current: Array<{ sql: string; params: Json[] }> = [];
    const recorder = (self: any) =>
      Effect.sync(() => {
        const [sql, params] = self.compile();
        current.push({ sql, params: (params as unknown[]).map(encodeParam) });
        return self;
      });
    await Effect.runPromise(
      Effect.gen(function* () {
        const sql = yield* SqlClient.SqlClient;
        for (const [id, name] of manifest) {
          const file = `apps/server/src/persistence/Migrations/${String(id).padStart(3, "0")}_${name}.ts`;
          const migration = (yield* Effect.promise(() => repoModule(file))).default;
          current = [];
          yield* sql
            .withTransaction(migration)
            .pipe(Effect.provideService(Statement.CurrentTransformer, recorder));
          recorded.push({ id, name, statements: current });
        }
      }).pipe(Effect.provide(NodeSqliteClient.layer({ filename: recordPath }))),
    );

    // 2. Replay the recorded statements (minus reads) on another fresh file and compare schemas.
    const isRead = (sql: string) =>
      /^\s*(SELECT|WITH\b[\s\S]*\bSELECT)\b/i.test(sql) && !/\b(INSERT|UPDATE|DELETE)\b/i.test(sql);
    const replayPath = NodePath.join(tempDir, "replay.sqlite");
    const replay = new NodeSqlite.DatabaseSync(replayPath);
    const toSqliteParam = (value: Json) =>
      isObject(value) && typeof value.$bytesBase64 === "string"
        ? Buffer.from(value.$bytesBase64, "base64")
        : (value as never);
    for (const migration of recorded) {
      replay.exec("BEGIN IMMEDIATE");
      for (const statement of migration.statements) {
        if (isRead(statement.sql)) continue;
        if (statement.params.length === 0) replay.exec(statement.sql);
        else replay.prepare(statement.sql).run(...statement.params.map(toSqliteParam));
      }
      replay.exec("COMMIT");
    }
    const schemaRows = (db: NodeSqlite.DatabaseSync) =>
      db
        .prepare(
          "SELECT type, name, tbl_name AS tblName, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
        )
        .all() as Array<{ type: string; name: string; tblName: string; sql: string | null }>;
    const replayed = schemaRows(replay);
    replay.close();
    const expected = reference.schema.filter((row) => row.name !== "effect_sql_migrations");
    if (JSON.stringify(replayed) !== JSON.stringify(expected)) {
      const names = (rows: typeof expected) =>
        new Set(rows.map((row) => `${row.type}:${row.name}`));
      const a = names(replayed);
      const b = names(expected);
      console.error("missing", [...b].filter((name) => !a.has(name)).slice(0, 20));
      console.error("extra", [...a].filter((name) => !b.has(name)).slice(0, 20));
      for (const row of expected) {
        const other = replayed.find(
          (candidate) => candidate.type === row.type && candidate.name === row.name,
        );
        if (other && other.sql !== row.sql) console.error("differs", row.name);
      }
      throw new Error("replayed migrations do not reproduce reference_statev2.sqlite");
    }
    const migrationsFixture = {
      ...header([
        MIGRATIONS_SOURCE,
        SQLITE_SOURCE,
        ...manifest.map(
          ([id, name]) =>
            `apps/server/src/persistence/Migrations/${String(id).padStart(3, "0")}_${name}.ts`,
        ),
      ]),
      notes: [
        "Every statement each real migration module ran (in order) on an empty database, recorded through effect/sql Statement.CurrentTransformer. params use JSON values; {$bytesBase64} marks a blob.",
        "readOnly marks statements that only read (SELECT); a port may skip them. Replaying the other statements in order, one IMMEDIATE transaction per migration, reproduces reference_statev2.sqlite's sqlite_master (minus the ledger table) exactly; this script checks that before writing.",
        "These are the fresh-database paths: a migration that branches on existing rows or columns recorded only the branch an empty database takes.",
        "Regenerate with: node rust/scripts/export-wave1b-goldens.ts sqlite",
      ],
      schemaObjects: expected.length,
      migrations: recorded.map((migration) => ({
        id: migration.id,
        name: migration.name,
        statements: migration.statements.map((statement) => ({
          sql: statement.sql,
          params: statement.params,
          readOnly: isRead(statement.sql),
        })),
      })),
    };
    console.log(
      `migrations_sql: ${recorded.reduce((sum, m) => sum + m.statements.length, 0)} statements`,
    );
    writeGolden("sqlite/migrations_sql.json", migrationsFixture);

    // 3. Populate a migrated database through the real stores, then read it back through them.
    const ProjectStore = await repoModule(PROJECT_STORE_SOURCE);
    const ProjectionStore = await repoModule(PROJECTION_STORE_SOURCE);
    const appEvents = await repoModule(APPLICATION_EVENT_SOURCE);
    const v2 = await repoModule(V2_SOURCE);
    const project = await repoModule(PROJECT_SOURCE);
    const queriesPath = NodePath.join(tempDir, "queries.sqlite");
    NodeFS.copyFileSync(NodePath.join(GOLDEN, "sqlite/reference_statev2.sqlite"), queriesPath);

    const sampleTypes = (schema: unknown, seed: number, count: number) => {
      const codec = Schema.toCodecJson(schema);
      const values = Effect.runSync(
        Arbitrary.sampleEffect(Arbitrary.schema(schema), { seed, count: count * 6, size: 3 }),
      ) as unknown[];
      return values
        .filter((value) => {
          try {
            return wellFormed(wire(Schema.encodeUnknownSync(codec)(value)));
          } catch {
            return false;
          }
        })
        .slice(0, count) as any[];
    };
    const iso = (offset: number) => new Date(Date.UTC(2026, 0, 1, 0, 0, offset)).toISOString();
    const projectIds = ["project-alpha", "project-beta", "project-gamma"];
    const created = sampleTypes(appEvents.ApplicationProjectCreatedEvent, 700, 3).map(
      (event, index) => ({
        ...event,
        sequence: index + 1,
        aggregateId: projectIds[index],
        occurredAt: iso(index),
        payload: {
          ...event.payload,
          projectId: projectIds[index],
          workspaceRoot: `/work/${projectIds[index]}`,
          createdAt: iso(index),
          updatedAt: iso(index),
        },
      }),
    );
    const deleted = {
      ...created[2],
      sequence: 4,
      type: "project.deleted",
      payload: { projectId: projectIds[2], deletedAt: iso(30) },
    };
    const threadMember = (v2.OrchestrationV2DomainEvent.members as any[]).find(
      (member) => member.fields.type.literal === "thread.created",
    );
    const threadIds = ["thread-one", "thread-two", "thread-three", "thread-four"];
    const threadEvents = sampleTypes(threadMember, 710, 4).map((event, index) => ({
      ...event,
      threadId: threadIds[index],
      payload: {
        ...event.payload,
        id: threadIds[index],
        projectId: projectIds[index % 2],
        deletedAt: null,
        archivedAt: index === 3 ? event.payload.createdAt : null,
      },
    }));

    const storesLayer = Layer.mergeAll(ProjectStore.layer, ProjectionStore.layer).pipe(
      Layer.provideMerge(NodeSqliteClient.layer({ filename: queriesPath })),
      Layer.provide(Digest.layerWebCrypto),
    );
    const read = await Effect.runPromise(
      Effect.gen(function* () {
        const projects = yield* ProjectStore.ProjectStoreV2;
        const projections = yield* ProjectionStore.ProjectionStoreV2;
        const sql = yield* SqlClient.SqlClient;
        for (const event of [...created, deleted])
          yield* sql.withTransaction(projects.apply(event));
        for (const event of threadEvents) yield* sql.withTransaction(projections.apply(event));
        const shells = yield* projects.listShells();
        const shellSnapshot = yield* projections.getShellSnapshot();
        return { shells, shellSnapshot };
      }).pipe(Effect.provide(storesLayer)),
    );
    const db = new NodeSqlite.DatabaseSync(queriesPath);
    const rows = (table: string, key: string) =>
      wire(db.prepare(`SELECT * FROM ${table} ORDER BY ${key}`).all()) as Json[];
    const projectRows = rows("projection_projects", "project_id");
    const threadRows = rows("orchestration_v2_projection_threads", "thread_id");
    db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
    db.close();
    const target = NodePath.join(GOLDEN, "sqlite/wave1b_queries.sqlite");
    NodeFS.rmSync(target, { force: true });
    const source = new NodeSqlite.DatabaseSync(queriesPath);
    source.exec(`VACUUM INTO '${target.replaceAll("'", "''")}'`);
    source.close();
    console.log("wrote rust/golden/sqlite/wave1b_queries.sqlite");

    const projectStoreSource = NodeFS.readFileSync(
      NodePath.join(ROOT, PROJECT_STORE_SOURCE),
      "utf8",
    );
    const listSql = /SELECT\s+project_id AS "projectId"[\s\S]*?FROM projection_projects/.exec(
      projectStoreSource,
    )?.[0];
    const queriesFixture = {
      ...header([
        PROJECT_STORE_SOURCE,
        PROJECTION_STORE_SOURCE,
        APPLICATION_EVENT_SOURCE,
        V2_SOURCE,
        PROJECT_SOURCE,
      ]),
      notes: [
        "database is a VACUUM INTO copy of reference_statev2.sqlite after the real ProjectStore.apply wrote 3 project.created + 1 project.deleted events and the real ProjectionStore.apply wrote 4 thread.created events (the last one archived). Copy it before opening read-write.",
        "projectRows/threadRows are SELECT * of each table ordered by primary key, as node:sqlite returns them (INTEGER as number, TEXT as string, NULL as null).",
        "listProjectShells.output is ProjectStore.listShells() encoded with OrchestrationProjectShell's JSON codec; listProjectShells.sql is the column list ProjectStore selects (WHERE deleted_at IS NULL ORDER BY created_at ASC, project_id ASC).",
        "shellSnapshot.output is ProjectionStore.getShellSnapshot() encoded with OrchestrationV2ThreadShellSnapshot's JSON codec.",
        "Regenerate with: node rust/scripts/export-wave1b-goldens.ts sqlite",
      ],
      database: "sqlite/wave1b_queries.sqlite",
      projectRows,
      threadRows,
      listProjectShells: {
        sql: listSql ?? null,
        where: "deleted_at IS NULL",
        orderBy: "created_at ASC, project_id ASC",
        output: wire(
          Schema.encodeUnknownSync(
            Schema.toCodecJson(Schema.Array(project.OrchestrationProjectShell)),
          )(read.shells),
        ),
      },
      shellSnapshot: {
        output: wire(
          Schema.encodeUnknownSync(Schema.toCodecJson(v2.OrchestrationV2ThreadShellSnapshot))(
            read.shellSnapshot,
          ),
        ),
      },
    };
    console.log(
      `wave1b_queries: ${projectRows.length} project rows, ${threadRows.length} thread rows`,
    );
    writeGolden("sqlite/wave1b_queries.json", queriesFixture);
  } finally {
    NodeFS.rmSync(tempDir, { recursive: true, force: true });
  }
}
