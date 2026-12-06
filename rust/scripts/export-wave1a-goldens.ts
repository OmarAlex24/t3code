// Wave 1A golden fixtures: inputs are authored here, every expected output comes from running the
// repo's real TS modules. Run from the repo root: node rust/scripts/export-wave1a-goldens.ts
// Output JSON is byte-stable; reference_statev2.sqlite differs only in migration timestamps.
import * as NodeCrypto from "node:crypto";
import * as NodeFS from "node:fs";
import * as NodeModule from "node:module";
import * as NodeOS from "node:os";
import * as NodePath from "node:path";
import * as NodeSqlite from "node:sqlite";
import * as NodeChildProcess from "node:child_process";
import * as NodeURL from "node:url";

// DateTimeUtc's JSON codec parses with `new Date(string)`, which reads offset-less times as host
// local time. Pin UTC so fixtures do not depend on the machine that generated them.
process.env.TZ = "UTC";

const ROOT = NodePath.resolve(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)), "../..");
const GOLDEN = NodePath.join(ROOT, "rust/golden");
const serverRequire = NodeModule.createRequire(NodePath.join(ROOT, "apps/server/package.json"));
const sharedRequire = NodeModule.createRequire(NodePath.join(ROOT, "packages/shared/package.json"));
const fromServer = (spec: string) =>
  import(NodeURL.pathToFileURL(serverRequire.resolve(spec)).href);
const fromShared = (spec: string) =>
  import(NodeURL.pathToFileURL(sharedRequire.resolve(spec)).href);
const repoModule = (relative: string) =>
  import(NodeURL.pathToFileURL(NodePath.join(ROOT, relative)).href);

const Effect = await fromServer("effect/Effect");
const Exit = await fromServer("effect/Exit");
const Layer = await fromServer("effect/Layer");
const Result = await fromServer("effect/Result");
const Schema = await fromServer("effect/Schema");
const DateTime = await fromServer("effect/DateTime");
const TestClock = await fromServer("effect/testing/TestClock");
const Mac = await fromServer("effect/crypto/Mac");
const Signature = await fromServer("effect/crypto/Signature");
const SecureRandom = await fromServer("effect/crypto/SecureRandom");
const Socket = await fromServer("effect/socket/Socket");
const NodeServices = await fromServer("@effect/platform-node/NodeServices");
const { p256 } = await fromShared("@noble/curves/nist");
const { sha256 } = await fromShared("@noble/hashes/sha2");

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };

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
  generatedBy: "rust/scripts/export-wave1a-goldens.ts",
  sources: sourceHashes(sources),
});

// Wire view of a value: what JSON.stringify sends (drops undefined keys, holes become null).
const wire = (value: unknown): Json => JSON.parse(JSON.stringify(value)) as Json;

const writeGolden = (relative: string, value: unknown) => {
  const target = NodePath.join(GOLDEN, relative);
  NodeFS.mkdirSync(NodePath.dirname(target), { recursive: true });
  NodeFS.writeFileSync(target, `${JSON.stringify(value, null, 2)}\n`);
  console.log(`wrote rust/golden/${relative}`);
};

const runPromise = <A>(effect: unknown): Promise<A> => Effect.runPromise(effect);

const BASE_SCHEMAS_SOURCE = "packages/contracts/src/baseSchemas.ts";
const base = await repoModule(BASE_SCHEMAS_SOURCE);

const STRING_INPUTS: Json[] = [
  "",
  " ",
  "abc",
  "  abc  ",
  "\tabc\n",
  "\r\n\u000b\u000cabc",
  "a b",
  " abc ",
  "　abc　",
  "﻿abc﻿",
  "\u0085abc\u0085",
  " abc ",
  "​abc​",
  " x ",
  " ",
  "　",
  "﻿",
  "\u0085",
  "   ",
  "\u0000abc\u0000",
  "\u001fabc",
  "😀 ",
  " 😀",
  "foo\\ ",
  "foo\\  ",
  "foo\\\t",
  " --flag a\\ ",
  "a\\",
  "a\\\\ ",
  "\\ ",
  " \\ ",
  "\\",
  "--x 'q'  ",
  "foo\\ ",
  "foo \\ 　",
  "refs/heads/main",
  " feature/x\t",
  " main",
  "main　",
  "  main  ",
];
const NON_STRING_INPUTS: Json[] = [0, 1, null, true, {}, [], ["a"]];
const NUMBER_INPUTS: Json[] = [
  0,
  1,
  -1,
  1.5,
  65535,
  65536,
  9007199254740991,
  9007199254740992,
  -9007199254740991,
  1e300,
  "1",
  null,
  true,
];

const vector = (schema: unknown, direction: "decode" | "encode", input: Json) => {
  const run = direction === "decode" ? Schema.decodeUnknownResult : Schema.encodeUnknownResult;
  const result = run(schema)(input);
  return Result.isSuccess(result)
    ? { input, ok: true, output: wire(result.success) }
    : { input, ok: false };
};

const stringSchemaVectors = (schema: unknown) => ({
  decode: [...STRING_INPUTS, ...NON_STRING_INPUTS].map((input) => vector(schema, "decode", input)),
  encode: STRING_INPUTS.map((input) => vector(schema, "encode", input)),
});

const numberSchemaVectors = (schema: unknown) => ({
  decode: NUMBER_INPUTS.map((input) => vector(schema, "decode", input)),
  encode: NUMBER_INPUTS.map((input) => vector(schema, "encode", input)),
});

const literalVectors = (schema: { literals: ReadonlyArray<string> }) => {
  const inputs: Json[] = [...schema.literals, "unknown-literal", "", " web", 1, null];
  return {
    literals: [...schema.literals],
    decode: inputs.map((input) => vector(schema, "decode", input)),
  };
};

const baseSource = NodeFS.readFileSync(NodePath.join(ROOT, BASE_SCHEMAS_SOURCE), "utf8");
const entityIds = [...baseSource.matchAll(/export const (\w+) = makeEntityId\("(\w+)"\)/g)].map(
  ([, exportName, brand]) => {
    if (exportName !== brand) throw new Error(`Entity id ${exportName} brands ${brand}`);
    return exportName!;
  },
);
if (entityIds.length < 25) throw new Error(`Found only ${entityIds.length} entity ids`);

// Every entity id is TrimmedNonEmptyString plus a brand; prove it before emitting one vector set.
const entityVectors = stringSchemaVectors(base.ThreadId);
for (const name of entityIds) {
  const vectors = stringSchemaVectors(base[name]);
  if (JSON.stringify(vectors) !== JSON.stringify(entityVectors)) {
    throw new Error(`Entity id ${name} differs from ThreadId`);
  }
}

const DATE_TIME_INPUTS: Json[] = [
  "2026-01-02T03:04:05.678Z",
  "2026-01-02T03:04:05Z",
  "2026-01-02 03:04:05Z",
  "2026-01-02T03:04:05.678z",
  "+002026-01-02T03:04:05.678Z",
  "-000001-01-01T00:00:00.000Z",
  "2026-01-02T24:00:00Z",
  "  2026-01-02T03:04:05Z  ",
  "Fri, 02 Jan 2026 03:04:05 GMT",
  "2026-01-02T03:04:05.1Z",
  "2026-01-02T03:04:05.123456Z",
  "2026-01-02T03:04:05+02:00",
  "2026-01-02T03:04:05.000-05:30",
  "2026-01-02",
  "2026-01-02T03:04",
  "1970-01-01T00:00:00.000Z",
  "2026-02-30T00:00:00.000Z",
  "2026-13-01T00:00:00.000Z",
  "not a date",
  "",
  0,
  1767323045678,
  null,
];
// Schema.DateTimeUtc's Type is a DateTime.Utc instance; the wire (RPC JSON) uses its JSON codec.
const DateTimeUtcJson = Schema.toCodecJson(Schema.DateTimeUtc);
const encodeDateTimeUtcJson = Schema.encodeSync(DateTimeUtcJson);
const decodeDateTimeUtcJson = Schema.decodeUnknownResult(DateTimeUtcJson);
const dateTimeVectors = DATE_TIME_INPUTS.map((input) => {
  const result = decodeDateTimeUtcJson(input);
  if (!Result.isSuccess(result)) return { input, ok: false };
  return {
    input,
    ok: true,
    epochMillis: DateTime.toEpochMillis(result.success),
    encoded: encodeDateTimeUtcJson(result.success),
  };
});

writeGolden("contracts/base_schemas.json", {
  ...header([BASE_SCHEMAS_SOURCE]),
  notes: [
    "decode/encode run Schema.decodeUnknownResult / encodeUnknownResult; ok:false means the schema rejects the input.",
    "entityIds all share the EntityId vectors (TrimmedNonEmptyString + brand); the generator asserts this.",
    "dateTimeUtc runs Schema.toCodecJson(Schema.DateTimeUtc), the wire codec of contracts/auth.ts timestamps; baseSchemas.ts only has IsoDateTime = Schema.String.",
    "That codec parses with V8 `new Date(string)` under TZ=UTC: offset-less times are host-local in production, and V8 rolls invalid days over (Feb 30 -> Mar 2).",
  ],
  entityIds,
  schemas: {
    TrimmedString: stringSchemaVectors(base.TrimmedString),
    TrimmedNonEmptyString: stringSchemaVectors(base.TrimmedNonEmptyString),
    NonBlankString: stringSchemaVectors(base.NonBlankString),
    CliArgsString: stringSchemaVectors(base.CliArgsString),
    GitRefName: stringSchemaVectors(base.GitRefName),
    IsoDateTime: stringSchemaVectors(base.IsoDateTime),
    EntityId: entityVectors,
    NonNegativeInt: numberSchemaVectors(base.NonNegativeInt),
    PositiveInt: numberSchemaVectors(base.PositiveInt),
    PortSchema: numberSchemaVectors(base.PortSchema),
    RpcClientId: numberSchemaVectors(base.RpcClientId),
  },
  literals: {
    DpopFailureReason: literalVectors(base.DpopFailureReason),
    ClientSurface: literalVectors(base.ClientSurface),
    ClientOs: literalVectors(base.ClientOs),
    ClientDeviceType: literalVectors(base.ClientDeviceType),
    ClientWebDeployment: literalVectors(base.ClientWebDeployment),
    ClientConnectionMethod: literalVectors(base.ClientConnectionMethod),
  },
  functions: {
    trimUnescapedCliArgEdges: STRING_INPUTS.map((input) => ({
      input,
      output: base.trimUnescapedCliArgEdges(input),
    })),
    trimAsciiWhitespace: STRING_INPUTS.map((input) => ({
      input,
      output: base.trimAsciiWhitespace(input),
    })),
  },
  dateTimeUtc: dateTimeVectors,
});

const CRYPTO_SOURCES = [
  "packages/shared/src/relayJwt.ts",
  "packages/shared/src/desktopBootstrapToken.ts",
  "packages/shared/src/desktopReadinessProof.ts",
  "packages/shared/src/dpopCommon.ts",
  "packages/shared/src/dpop.ts",
  "packages/shared/src/relaySigning.ts",
];
const relayJwt = await repoModule("packages/shared/src/relayJwt.ts");
const bootstrap = await repoModule("packages/shared/src/desktopBootstrapToken.ts");
const readiness = await repoModule("packages/shared/src/desktopReadinessProof.ts");
const dpop = await repoModule("packages/shared/src/dpop.ts");

const cryptoLayer = Layer.mergeAll(Mac.layerWebCrypto, Signature.layerWebCrypto).pipe(
  Layer.provide(SecureRandom.layerWebCrypto),
);
const withCrypto = <A>(effect: unknown, nowMs = 0): Promise<A> =>
  runPromise(
    Effect.gen(function* () {
      yield* TestClock.setTime(nowMs);
      return yield* effect;
    }).pipe(Effect.provide(Layer.merge(cryptoLayer, TestClock.layer()))),
  );

const seed = (label: string) => NodeCrypto.createHash("sha256").update(label).digest();
const ed25519Key = (label: string) => {
  const privateKey = NodeCrypto.createPrivateKey({
    key: Buffer.concat([Buffer.from("302e020100300506032b657004220420", "hex"), seed(label)]),
    format: "der",
    type: "pkcs8",
  });
  return {
    privateKey,
    privatePem: privateKey.export({ format: "pem", type: "pkcs8" }).toString(),
    publicPem: NodeCrypto.createPublicKey(privateKey)
      .export({ format: "pem", type: "spki" })
      .toString(),
  };
};
const relayKey = ed25519Key("t3code-golden-relay-key");
const otherRelayKey = ed25519Key("t3code-golden-other-relay-key");

const b64u = (value: string | Uint8Array) => Buffer.from(value).toString("base64url");
// Hand-built tokens for headers the TS signer refuses to produce; signed with the same key.
const handSignedEd25519 = (headerJson: string, payloadJson: string, key = relayKey.privateKey) => {
  const input = `${b64u(headerJson)}.${b64u(payloadJson)}`;
  return `${input}.${b64u(NodeCrypto.sign(null, Buffer.from(input), key))}`;
};

const NOW_MS = 1_800_000_100_000;
const NOW_S = NOW_MS / 1000;
const ISSUER = "https://relay.t3.codes";
const AUDIENCE = "env_golden";
const LINK = relayJwt.RELAY_LINK_PROOF_TYP;
const basePayload = (overrides: Record<string, unknown> = {}) => ({
  iss: ISSUER,
  aud: AUDIENCE,
  sub: "link-request",
  iat: NOW_S - 10,
  exp: NOW_S + 290,
  nonce: "n-1",
  ...overrides,
});

const signVectors: Array<{ typ: string; payload: Record<string, unknown> }> = [
  { typ: LINK, payload: basePayload() },
  { typ: relayJwt.RELAY_MINT_REQUEST_TYP, payload: basePayload({ aud: [AUDIENCE, "other"] }) },
  {
    typ: relayJwt.RELAY_HEALTH_RESPONSE_TYP,
    payload: {
      iss: ISSUER,
      iat: NOW_S,
      data: { z: 1, a: [true, null, 'é😀\n"quoted" \\   </script>'] },
      ratio: 1.5,
      negative: -42,
    },
  },
  { typ: relayJwt.RELAY_HOOK_DELIVERY_TYP, payload: {} },
];
const signed = [];
for (const { typ, payload } of signVectors) {
  const token = await withCrypto<string>(
    relayJwt.signRelayJwt({ privateKey: relayKey.privatePem, typ, payload }),
  );
  signed.push({ typ, payload, token });
}
const validToken = signed[0]!.token;

const signWith = (typ: string, payload: Record<string, unknown>) =>
  withCrypto<string>(relayJwt.signRelayJwt({ privateKey: relayKey.privatePem, typ, payload }));

const tamper = (token: string, segment: 1 | 2) => {
  const parts = token.split(".");
  const target = parts[segment]!;
  // Flip a middle character so the segment stays canonical base64url.
  const index = Math.floor(target.length / 2);
  const replacement = target[index] === "A" ? "B" : "A";
  parts[segment] = target.slice(0, index) + replacement + target.slice(index + 1);
  return parts.join(".");
};

const verifyCases: Array<{
  name: string;
  token: string;
  typ?: string;
  issuer?: string;
  audience?: string;
  maxTokenAgeSeconds?: number;
  publicKeyPem?: string;
  nowMs?: number;
}> = [
  { name: "valid", token: validToken },
  { name: "typ_mismatch", token: validToken, typ: relayJwt.RELAY_MINT_REQUEST_TYP },
  { name: "typ_uppercase", token: await signWith(LINK.toUpperCase(), basePayload()) },
  { name: "typ_media_type_prefix", token: await signWith(`application/${LINK}`, basePayload()) },
  { name: "issuer_mismatch", token: validToken, issuer: `${ISSUER}/` },
  { name: "issuer_missing", token: await signWith(LINK, basePayload({ iss: undefined })) },
  { name: "audience_mismatch", token: validToken, audience: "env_other" },
  { name: "audience_in_array", token: signed[1]!.token, typ: relayJwt.RELAY_MINT_REQUEST_TYP },
  { name: "audience_missing", token: await signWith(LINK, basePayload({ aud: undefined })) },
  { name: "exp_boundary_expired", token: await signWith(LINK, basePayload({ exp: NOW_S - 60 })) },
  { name: "exp_within_tolerance", token: await signWith(LINK, basePayload({ exp: NOW_S - 59 })) },
  { name: "exp_invalid_type", token: await signWith(LINK, basePayload({ exp: "soon" })) },
  { name: "nbf_not_yet_valid", token: await signWith(LINK, basePayload({ nbf: NOW_S + 61 })) },
  { name: "nbf_within_tolerance", token: await signWith(LINK, basePayload({ nbf: NOW_S + 60 })) },
  { name: "iat_missing", token: await signWith(LINK, basePayload({ iat: undefined })) },
  { name: "iat_future", token: await signWith(LINK, basePayload({ iat: NOW_S + 61 })) },
  { name: "iat_age_boundary_ok", token: await signWith(LINK, basePayload({ iat: NOW_S - 360 })) },
  { name: "iat_too_old", token: await signWith(LINK, basePayload({ iat: NOW_S - 361 })) },
  {
    name: "iat_old_with_custom_max_age",
    token: await signWith(LINK, basePayload({ iat: NOW_S - 3000 })),
    maxTokenAgeSeconds: 3600,
  },
  { name: "iat_fractional", token: await signWith(LINK, basePayload({ iat: NOW_S - 10.5 })) },
  { name: "sub_wrong_type", token: await signWith(LINK, basePayload({ sub: 7 })) },
  { name: "tampered_payload", token: tamper(validToken, 1) },
  { name: "tampered_signature", token: tamper(validToken, 2) },
  { name: "wrong_public_key", token: validToken, publicKeyPem: otherRelayKey.publicPem },
  {
    name: "alg_hs256",
    token: handSignedEd25519(
      JSON.stringify({ alg: "HS256", typ: LINK }),
      JSON.stringify(basePayload()),
    ),
  },
  {
    name: "alg_none",
    token: `${b64u(JSON.stringify({ alg: "none", typ: LINK }))}.${b64u(JSON.stringify(basePayload()))}.`,
  },
  {
    name: "crit_header",
    token: handSignedEd25519(
      JSON.stringify({ alg: "EdDSA", typ: LINK, crit: ["exp"] }),
      JSON.stringify(basePayload()),
    ),
  },
  {
    name: "extra_header_fields",
    token: handSignedEd25519(
      JSON.stringify({ alg: "EdDSA", typ: LINK, kid: "k1", x5u: "https://example.com" }),
      JSON.stringify(basePayload()),
    ),
  },
  {
    name: "payload_array",
    token: handSignedEd25519(JSON.stringify({ alg: "EdDSA", typ: LINK }), "[1,2]"),
  },
  {
    name: "payload_not_json",
    token: handSignedEd25519(JSON.stringify({ alg: "EdDSA", typ: LINK }), "{nope"),
  },
  { name: "two_segments", token: validToken.split(".").slice(0, 2).join(".") },
  { name: "padded_segment", token: `${validToken}=` },
  { name: "non_canonical_tail", token: `${validToken.slice(0, -1)}${"_"}` },
  { name: "empty", token: "" },
];

const verifyResults = [];
for (const testCase of verifyCases) {
  const input = {
    publicKeyPem: testCase.publicKeyPem ?? relayKey.publicPem,
    token: testCase.token,
    typ: testCase.typ ?? LINK,
    issuer: testCase.issuer ?? ISSUER,
    audience: testCase.audience ?? AUDIENCE,
    nowMs: testCase.nowMs ?? NOW_MS,
    ...(testCase.maxTokenAgeSeconds === undefined
      ? {}
      : { maxTokenAgeSeconds: testCase.maxTokenAgeSeconds }),
  };
  const outcome = await withCrypto<unknown>(
    relayJwt
      .verifyRelayJwt(Schema.Unknown, {
        publicKey: input.publicKeyPem,
        token: input.token,
        typ: input.typ,
        issuer: input.issuer,
        audience: input.audience,
        ...(input.maxTokenAgeSeconds === undefined
          ? {}
          : { maxTokenAge: `${input.maxTokenAgeSeconds} seconds` }),
      })
      .pipe(
        Effect.map((claims: unknown) => ({ ok: true, claims: wire(claims) })),
        Effect.catch((error: unknown) =>
          Effect.succeed({
            ok: false,
            diagnosticCode: relayJwt.RelayJwtError.diagnosticCode(error),
          }),
        ),
      ),
    input.nowMs,
  );
  verifyResults.push({ name: testCase.name, input, expected: outcome });
}

const decodeResults = [];
for (const token of [
  validToken,
  signed[2]!.token,
  tamper(validToken, 2),
  verifyCases.find((c) => c.name === "alg_hs256")!.token,
  verifyCases.find((c) => c.name === "payload_array")!.token,
  "a.b",
  "",
]) {
  decodeResults.push({
    token,
    expected: await withCrypto<unknown>(
      relayJwt.decodeRelayJwt(token).pipe(
        Effect.map((claims: unknown) => ({ ok: true, claims: wire(claims) })),
        Effect.catch((error: unknown) =>
          Effect.succeed({
            ok: false,
            diagnosticCode: relayJwt.RelayJwtError.diagnosticCode(error),
          }),
        ),
      ),
    ),
  });
}

const BOOTSTRAP_SECRET = "golden-desktop-secret";
const WINDOW_MS = bootstrap.DESKTOP_BOOTSTRAP_TOKEN_WINDOW_MS as number;
const bootstrapCurrent = [];
for (const nowMs of [0, 1, WINDOW_MS - 1, WINDOW_MS, NOW_MS, 4_102_444_800_000]) {
  for (const secret of [BOOTSTRAP_SECRET, "", "ünïcødé 🔑"]) {
    // An empty secret is a defect (WebCrypto refuses empty HMAC keys); recorded as token: null.
    const exit = await withCrypto<{ _tag: string; value?: string }>(
      Effect.exit(bootstrap.currentDesktopBootstrapToken(secret, nowMs)),
    );
    bootstrapCurrent.push({ secret, nowMs, token: Exit.isSuccess(exit) ? exit.value : null });
  }
}
const bootstrapValidity = [];
const issuedAt = NOW_MS;
const issuedToken = await withCrypto<string>(
  bootstrap.currentDesktopBootstrapToken(BOOTSTRAP_SECRET, issuedAt),
);
for (const offsetWindows of [-2, -1, 0, 1, 2]) {
  const nowMs = issuedAt + offsetWindows * WINDOW_MS;
  for (const token of [issuedToken, issuedToken.toUpperCase(), ` ${issuedToken}`, "", "00"]) {
    bootstrapValidity.push({
      secret: BOOTSTRAP_SECRET,
      token,
      nowMs,
      valid: await withCrypto<boolean>(
        bootstrap.isValidDesktopBootstrapToken(BOOTSTRAP_SECRET, token, nowMs),
      ),
    });
  }
}

const READINESS_SECRET = "golden-readiness-secret";
const readinessProofs = [];
for (const challenge of ["abc", "", "x".repeat(128), "é😀 spaced"]) {
  readinessProofs.push({
    secret: READINESS_SECRET,
    challenge,
    proof: await withCrypto<string>(readiness.desktopReadinessProof(READINESS_SECRET, challenge)),
  });
}
const readinessValidity = [];
const goodProof = readinessProofs[0]!.proof;
for (const proof of [
  goodProof,
  `  ${goodProof}\n`,
  ` ${goodProof}﻿`,
  `\u0085${goodProof}`,
  goodProof.toUpperCase(),
  goodProof.slice(1),
  "",
]) {
  readinessValidity.push({
    secret: READINESS_SECRET,
    challenge: "abc",
    proof,
    valid: await withCrypto<boolean>(
      readiness.isValidDesktopReadinessProof(READINESS_SECRET, "abc", proof),
    ),
  });
}

// DPoP: deterministic P-256 key and RFC 6979 signatures from noble, the curve dpop.ts verifies with.
const dpopSecret = seed("t3code-golden-dpop-key");
const dpopPublic = p256.getPublicKey(dpopSecret, false) as Uint8Array;
const dpopJwk = {
  kty: "EC",
  crv: "P-256",
  x: b64u(dpopPublic.slice(1, 33)),
  y: b64u(dpopPublic.slice(33, 65)),
};
const otherDpopPublic = p256.getPublicKey(seed("t3code-golden-other-dpop-key"), false);
const otherDpopJwk = {
  kty: "EC",
  crv: "P-256",
  x: b64u(otherDpopPublic.slice(1, 33)),
  y: b64u(otherDpopPublic.slice(33, 65)),
};
const DPOP_NOW = 1_800_000_000;
const DPOP_URL = "https://example.com/oauth/token";
const ACCESS_TOKEN = "golden-access-token";

const dpopSign = (input: string, options: { highS?: boolean } = {}) => {
  const signature = p256.sign(sha256(new TextEncoder().encode(input)), dpopSecret, {
    prehash: false,
    lowS: true,
  });
  const normalized = options.highS
    ? new p256.Signature(signature.r, p256.CURVE.n - signature.s)
    : signature;
  return b64u(normalized.toCompactRawBytes());
};
const dpopProof = (
  options: {
    header?: Record<string, unknown>;
    payload?: Record<string, unknown>;
    rawHeader?: string;
    rawPayload?: string;
    highS?: boolean;
  } = {},
) => {
  const headerSegment =
    options.rawHeader ??
    b64u(JSON.stringify({ typ: "dpop+jwt", alg: "ES256", jwk: dpopJwk, ...options.header }));
  const payloadSegment =
    options.rawPayload ??
    b64u(
      JSON.stringify({
        htm: "POST",
        htu: DPOP_URL,
        jti: "proof-1",
        iat: DPOP_NOW,
        ...options.payload,
      }),
    );
  const input = `${headerSegment}.${payloadSegment}`;
  return `${input}.${dpopSign(input, options)}`;
};
const goodProofToken = dpopProof();
const swapSignature = (proof: string, from: string) =>
  `${proof.split(".").slice(0, 2).join(".")}.${from.split(".")[2]}`;

const dpopCases: Array<{
  name: string;
  proof: string | null;
  method?: string;
  url?: string;
  nowEpochSeconds?: number;
  expectedThumbprint?: string;
  expectedAccessToken?: string;
  maxAgeSeconds?: number;
}> = [
  { name: "valid", proof: goodProofToken },
  { name: "valid_url_query_and_hash_stripped", proof: goodProofToken, url: `${DPOP_URL}?x=1#frag` },
  {
    name: "valid_url_default_port_host_case",
    proof: goodProofToken,
    url: "https://EXAMPLE.com:443/oauth/token",
  },
  {
    name: "valid_method_case_insensitive",
    proof: dpopProof({ payload: { htm: "post" } }),
    method: "Post",
  },
  {
    name: "valid_expected_thumbprint",
    proof: goodProofToken,
    expectedThumbprint: dpop.computeDpopJwkThumbprint(dpopJwk),
  },
  {
    name: "valid_with_ath",
    proof: dpopProof({ payload: { ath: dpop.computeDpopAccessTokenHash(ACCESS_TOKEN) } }),
    expectedAccessToken: ACCESS_TOKEN,
  },
  {
    name: "valid_extra_jwk_member",
    proof: dpopProof({ header: { jwk: { ...dpopJwk, kid: "k1" } } }),
  },
  {
    name: "valid_time_window_boundary_past",
    proof: dpopProof({ payload: { iat: DPOP_NOW - 300 } }),
  },
  {
    name: "valid_time_window_boundary_future",
    proof: dpopProof({ payload: { iat: DPOP_NOW + 300 } }),
  },
  { name: "valid_high_s_signature", proof: dpopProof({ highS: true }) },
  { name: "missing_null", proof: null },
  { name: "missing_empty", proof: "" },
  { name: "missing_whitespace", proof: "  \t" },
  { name: "malformed_two_parts", proof: "a.b" },
  { name: "malformed_empty_part", proof: "a..c" },
  { name: "malformed_four_parts", proof: `${goodProofToken}.d` },
  { name: "malformed_header_typ", proof: dpopProof({ header: { typ: "jwt" } }) },
  { name: "malformed_header_alg", proof: dpopProof({ header: { alg: "RS256" } }) },
  {
    name: "malformed_header_private_d",
    proof: dpopProof({ header: { jwk: { ...dpopJwk, d: "AAAA" } } }),
  },
  {
    name: "malformed_header_crv",
    proof: dpopProof({ header: { jwk: { ...dpopJwk, crv: "P-384" } } }),
  },
  {
    name: "malformed_header_empty_x",
    proof: dpopProof({ header: { jwk: { ...dpopJwk, x: "" } } }),
  },
  { name: "malformed_header_not_json", proof: dpopProof({ rawHeader: b64u("{nope") }) },
  { name: "malformed_payload_missing_jti", proof: dpopProof({ payload: { jti: undefined } }) },
  { name: "malformed_payload_empty_htm", proof: dpopProof({ payload: { htm: "" } }) },
  {
    name: "malformed_payload_fractional_iat",
    proof: dpopProof({ payload: { iat: DPOP_NOW + 0.5 } }),
  },
  {
    name: "malformed_payload_string_iat",
    proof: dpopProof({ payload: { iat: String(DPOP_NOW) } }),
  },
  { name: "malformed_payload_numeric_ath", proof: dpopProof({ payload: { ath: 1 } }) },
  {
    name: "key_mismatch",
    proof: goodProofToken,
    expectedThumbprint: dpop.computeDpopJwkThumbprint(otherDpopJwk),
  },
  { name: "method_mismatch", proof: goodProofToken, method: "GET" },
  { name: "url_mismatch_path", proof: goodProofToken, url: "https://example.com/oauth/other" },
  { name: "url_mismatch_invalid_url", proof: goodProofToken, url: "not a url" },
  {
    name: "url_mismatch_htu_has_query",
    proof: dpopProof({ payload: { htu: `${DPOP_URL}?x=1` } }),
    url: `${DPOP_URL}?x=1`,
  },
  {
    name: "ath_mismatch",
    proof: dpopProof({ payload: { ath: dpop.computeDpopAccessTokenHash("other") } }),
    expectedAccessToken: ACCESS_TOKEN,
  },
  { name: "ath_missing", proof: goodProofToken, expectedAccessToken: ACCESS_TOKEN },
  {
    name: "ath_ignored_without_expected_token",
    proof: dpopProof({ payload: { ath: "anything" } }),
  },
  {
    name: "invalid_signature_swapped",
    proof: swapSignature(dpopProof({ payload: { jti: "proof-2" } }), goodProofToken),
  },
  { name: "invalid_signature_other_key", proof: dpopProof({ header: { jwk: otherDpopJwk } }) },
  { name: "time_window_past", proof: dpopProof({ payload: { iat: DPOP_NOW - 301 } }) },
  { name: "time_window_future", proof: dpopProof({ payload: { iat: DPOP_NOW + 301 } }) },
  {
    name: "time_window_custom_max_age",
    proof: dpopProof({ payload: { iat: DPOP_NOW - 11 } }),
    maxAgeSeconds: 10,
  },
  {
    name: "time_checked_after_signature",
    proof: swapSignature(dpopProof({ payload: { iat: DPOP_NOW - 999 } }), goodProofToken),
  },
  {
    name: "invalid_header_base64_char",
    proof: `!!!.${goodProofToken.split(".").slice(1).join(".")}`,
  },
  {
    name: "header_base64_padding",
    proof: (() => {
      const [h, p, s] = goodProofToken.split(".");
      return `${h}==.${p}.${s}`;
    })(),
  },
  {
    name: "header_base64_standard_alphabet",
    proof: (() => {
      // Grow a `kid` until the header's base64url uses both `-` and `_`, so the standard
      // alphabet rewrite really contains `+` and `/`.
      let kid = "";
      let proof = dpopProof();
      while (!/-/.test(proof.split(".")[0]!) || !/_/.test(proof.split(".")[0]!)) {
        if (kid.length > 64) throw new Error("could not build a header using - and _");
        kid += "?>";
        proof = dpopProof({ header: { kid } });
      }
      const [h, p, s] = proof.split(".");
      const standard = Buffer.from(h!, "base64url").toString("base64").replace(/=+$/, "");
      if (!standard.includes("+") || !standard.includes("/")) {
        throw new Error("header_base64_standard_alphabet must contain '+' and '/'");
      }
      return `${standard}.${p}.${s}`;
    })(),
  },
  {
    name: "invalid_signature_base64_char",
    proof: `${goodProofToken.split(".").slice(0, 2).join(".")}.***`,
  },
  {
    name: "invalid_signature_der_length",
    proof: `${goodProofToken.split(".").slice(0, 2).join(".")}.${b64u(new Uint8Array(70))}`,
  },
  {
    name: "invalid_jwk_short_x",
    proof: dpopProof({ header: { jwk: { ...dpopJwk, x: b64u(new Uint8Array(31).fill(1)) } } }),
  },
  {
    name: "invalid_jwk_not_on_curve",
    proof: dpopProof({ header: { jwk: { ...dpopJwk, y: b64u(new Uint8Array(32).fill(7)) } } }),
  },
  { name: "leading_space_proof", proof: ` ${goodProofToken}` },
];
const dpopResults = dpopCases.map((testCase) => {
  const input = {
    proof: testCase.proof,
    method: testCase.method ?? "POST",
    url: testCase.url ?? DPOP_URL,
    nowEpochSeconds: testCase.nowEpochSeconds ?? DPOP_NOW,
    ...(testCase.expectedThumbprint === undefined
      ? {}
      : { expectedThumbprint: testCase.expectedThumbprint }),
    ...(testCase.expectedAccessToken === undefined
      ? {}
      : { expectedAccessToken: testCase.expectedAccessToken }),
    ...(testCase.maxAgeSeconds === undefined ? {} : { maxAgeSeconds: testCase.maxAgeSeconds }),
  };
  const result = dpop.verifyDpopProof(input);
  return {
    name: testCase.name,
    input,
    expected: result.ok
      ? { ok: true, thumbprint: result.thumbprint, jti: result.jti, iat: result.iat }
      : { ok: false, code: result.code, reason: result.reason },
  };
});

const HTU_INPUTS = [
  DPOP_URL,
  "https://example.com",
  "HTTP://Example.COM:80/a/../b?q=1#h",
  "https://example.com:8443/path/?",
  "https://user:pa ss@example.com/p",
  "https://bücher.example/straße",
  "https://example.com/a b/%7e",
  "  https://example.com/x  ",
  "https://[::1]:443/",
  "http://127.0.0.1:80",
  "wss://example.com/ws?token=1",
  "file:///tmp/x",
  "mailto:someone@example.com",
  "not a url",
  "",
  "//example.com/x",
];

writeGolden("wire/crypto.json", {
  ...header(CRYPTO_SOURCES),
  notes: [
    "Relay keys are Ed25519 PKCS#8/SPKI PEMs built from fixed seeds; Ed25519 signing is deterministic, so Rust must reproduce `token` byte-for-byte.",
    "verify/decode outcomes use RelayJwtError.diagnosticCode; verify ran with Schema.Unknown so `claims` is the full payload.",
    "verify uses clockTolerance 60s and maxTokenAge 5 minutes unless maxTokenAgeSeconds is given; nowMs is the verifier clock.",
    "DPoP proofs are signed with noble p256 RFC 6979 low-S signatures over sha256(header.payload); valid_high_s_signature negates s.",
  ],
  relayJwt: {
    constants: {
      RELAY_LINK_PROOF_TYP: relayJwt.RELAY_LINK_PROOF_TYP,
      RELAY_MINT_REQUEST_TYP: relayJwt.RELAY_MINT_REQUEST_TYP,
      RELAY_HEALTH_REQUEST_TYP: relayJwt.RELAY_HEALTH_REQUEST_TYP,
      RELAY_MINT_RESPONSE_TYP: relayJwt.RELAY_MINT_RESPONSE_TYP,
      RELAY_HEALTH_RESPONSE_TYP: relayJwt.RELAY_HEALTH_RESPONSE_TYP,
      RELAY_ACTIVITY_PUBLISH_TYP: relayJwt.RELAY_ACTIVITY_PUBLISH_TYP,
      RELAY_MANAGED_TUNNEL_RECOVERY_TYP: relayJwt.RELAY_MANAGED_TUNNEL_RECOVERY_TYP,
      RELAY_HOOK_DELIVERY_TYP: relayJwt.RELAY_HOOK_DELIVERY_TYP,
      RELAY_HOOK_DELIVERY_HEADER: relayJwt.RELAY_HOOK_DELIVERY_HEADER,
    },
    keys: {
      privatePem: relayKey.privatePem,
      publicPem: relayKey.publicPem,
      // Same key with literal "\n" escapes, as it arrives from env vars; normalizePem must accept it.
      privatePemEscaped: `  ${relayKey.privatePem.trim().replaceAll("\n", "\\n")}  `,
      otherPublicPem: otherRelayKey.publicPem,
    },
    normalizeRelayIssuer: [
      ISSUER,
      `${ISSUER}/`,
      `  ${ISSUER}///  `,
      ` ${ISSUER}/﻿`,
      "/",
      "",
      "https://relay.t3.codes/path//",
    ].map((input) => ({ input, output: relayJwt.normalizeRelayIssuer(input) })),
    sign: signed,
    verify: verifyResults,
    decode: decodeResults,
  },
  desktopBootstrapToken: {
    windowMs: WINDOW_MS,
    current: bootstrapCurrent,
    isValid: bootstrapValidity,
  },
  desktopReadinessProof: {
    constants: {
      DESKTOP_READINESS_PROOF_PATH: readiness.DESKTOP_READINESS_PROOF_PATH,
      DESKTOP_READINESS_CHALLENGE_PARAM: readiness.DESKTOP_READINESS_CHALLENGE_PARAM,
      DESKTOP_READINESS_CHALLENGE_MAX_LENGTH: readiness.DESKTOP_READINESS_CHALLENGE_MAX_LENGTH,
    },
    proofs: readinessProofs,
    isValid: readinessValidity,
  },
  dpop: {
    maxClockSkewSeconds: dpop.DPOP_MAX_CLOCK_SKEW_SECONDS,
    jwk: dpopJwk,
    otherJwk: otherDpopJwk,
    thumbprints: [dpopJwk, otherDpopJwk, { ...dpopJwk, kid: "ignored" }].map((jwk) => ({
      jwk,
      thumbprint: dpop.computeDpopJwkThumbprint(jwk),
    })),
    accessTokenHashes: [ACCESS_TOKEN, "", "é😀"].map((accessToken) => ({
      accessToken,
      hash: dpop.computeDpopAccessTokenHash(accessToken),
    })),
    normalizeHtu: HTU_INPUTS.map((input) => ({ input, output: dpop.normalizeDpopHtu(input) })),
    verify: dpopResults,
  },
});

const PURE_SOURCES = [
  "packages/shared/src/orchestrationV2DedupedBodies.ts",
  "packages/contracts/src/orchestrationV2IdTable.ts",
  "packages/shared/src/socketFrameParts.ts",
  "packages/shared/src/changedFileKind.ts",
  "packages/shared/src/advertisedEndpoint.ts",
];
const deduped = await repoModule("packages/shared/src/orchestrationV2DedupedBodies.ts");
const idTable = await repoModule("packages/contracts/src/orchestrationV2IdTable.ts");
const frames = await repoModule("packages/shared/src/socketFrameParts.ts");
const changed = await repoModule("packages/shared/src/changedFileKind.ts");
const endpoint = await repoModule("packages/shared/src/advertisedEndpoint.ts");

// Turn items carry only the fields the dedupe rules read plus a few passengers; the functions
// do not validate, and the Rust port works on JSON values.
const files = [
  { path: "src/a.ts", kind: "modified", additions: 3, deletions: 1 },
  { path: " spaced name.md", kind: "added", additions: 10, deletions: 0 },
];
const sourceSpec = {
  messages: { "msg-1": "Hello there", "msg-2": "different record text", "msg-empty": "" },
  checkpoints: { "cp-1": files, "cp-2": [files[0]] },
  subagents: {
    "sa-1": { prompt: "Do the thing", result: "Done" },
    "sa-2": { prompt: "", result: null },
    "sa-3": { prompt: "Marked", result: "Also marked", promptOmitted: true, resultOmitted: true },
  },
} as const;
const sourceFromSpec = (spec: typeof sourceSpec) => ({
  messageText: (id: string) => (spec.messages as Record<string, string>)[id],
  checkpointFiles: (id: string) => (spec.checkpoints as Record<string, unknown>)[id],
  subagent: (id: string) => (spec.subagents as Record<string, unknown>)[id],
});
const turnItemInputs: Array<Record<string, unknown>> = [
  { id: "ti-1", type: "user_message", messageId: "msg-1", text: "Hello there", ordinal: 1 },
  { id: "ti-2", type: "assistant_message", messageId: "msg-1", text: "Hello there" },
  { id: "ti-3", type: "assistant_message", messageId: "msg-2", text: "item text differs" },
  { id: "ti-4", type: "user_message", messageId: "msg-missing", text: "orphan" },
  { id: "ti-5", type: "user_message", messageId: "msg-empty", text: "" },
  { id: "ti-6", type: "checkpoint", checkpointId: "cp-1", files, status: "ready" },
  { id: "ti-7", type: "checkpoint", checkpointId: "cp-1", files: [files[1], files[0]] },
  { id: "ti-8", type: "checkpoint", checkpointId: "cp-2", files: [] },
  { id: "ti-9", type: "checkpoint", checkpointId: "cp-missing", files },
  { id: "ti-10", type: "subagent", subagentId: "sa-1", prompt: "Do the thing", result: "Done" },
  { id: "ti-11", type: "subagent", subagentId: "sa-1", prompt: "Do the thing", result: "Other" },
  { id: "ti-12", type: "subagent", subagentId: "sa-2", prompt: "", result: null },
  { id: "ti-13", type: "subagent", subagentId: "sa-missing", prompt: "p", result: "r" },
  { id: "ti-14", type: "tool_call", text: "Hello there", messageId: "msg-1" },
];
const restoreInputs: Array<Record<string, unknown>> = [
  { id: "ti-1", type: "user_message", messageId: "msg-1", text: "", textOmitted: true, ordinal: 1 },
  { id: "ti-4", type: "user_message", messageId: "msg-missing", text: "", textOmitted: true },
  { id: "ti-3", type: "assistant_message", messageId: "msg-2", text: "unchanged" },
  {
    id: "ti-6",
    type: "checkpoint",
    checkpointId: "cp-1",
    files: [],
    filesOmitted: true,
    status: "ready",
  },
  { id: "ti-9", type: "checkpoint", checkpointId: "cp-missing", files: [], filesOmitted: true },
  {
    id: "ti-10",
    type: "subagent",
    subagentId: "sa-1",
    prompt: "",
    promptOmitted: true,
    result: null,
    resultOmitted: true,
  },
  {
    id: "ti-11",
    type: "subagent",
    subagentId: "sa-1",
    prompt: "",
    promptOmitted: true,
    result: "Other",
  },
  {
    id: "ti-15",
    type: "subagent",
    subagentId: "sa-3",
    prompt: "",
    promptOmitted: true,
    result: null,
    resultOmitted: true,
  },
  {
    id: "ti-13",
    type: "subagent",
    subagentId: "sa-missing",
    prompt: "",
    promptOmitted: true,
    result: "r",
  },
  { id: "ti-14", type: "tool_call", text: "", textOmitted: true, messageId: "msg-1" },
];
const subagentPairs: Array<[Record<string, unknown>, Record<string, unknown> | undefined]> = [
  [
    { prompt: "p", result: "r", status: "done" },
    { prompt: "p", result: "r" },
  ],
  [
    { prompt: "p", result: "r" },
    { prompt: "p", result: "other" },
  ],
  [
    { prompt: "", result: null },
    { prompt: "", result: null },
  ],
  [
    { prompt: "p", result: null },
    { prompt: "p", result: null },
  ],
  [{ prompt: "p", result: "r" }, undefined],
  [
    { prompt: "p", result: "r", promptOmitted: true },
    { prompt: "p", result: "x" },
  ],
];
const restorePairs: Array<[Record<string, unknown>, Record<string, unknown> | undefined]> = [
  [
    { prompt: "", promptOmitted: true, result: null, resultOmitted: true, status: "done" },
    { prompt: "p", result: "r" },
  ],
  [
    { prompt: "", promptOmitted: true, result: "kept" },
    { prompt: "p", result: "r" },
  ],
  [
    { prompt: "", promptOmitted: true, result: null, resultOmitted: true },
    { prompt: "", promptOmitted: true, result: "r" },
  ],
  [{ prompt: "", promptOmitted: true, result: null, resultOmitted: true }, undefined],
  [
    { prompt: "plain", result: "plain" },
    { prompt: "p", result: "r" },
  ],
  [
    { resultOmitted: true, prompt: "", promptOmitted: true, result: null },
    { prompt: "p", result: "r", resultOmitted: true },
  ],
];

const THREAD = "thread-1";
const projectionFor = (items: Array<Record<string, unknown>>) => ({
  thread: { id: THREAD, title: "Golden" },
  messages: [
    { id: "msg-1", threadId: THREAD, text: "Hello there" },
    { id: "msg-2", threadId: THREAD, text: "different record text" },
  ],
  checkpoints: [{ id: "cp-1", threadId: THREAD, files }],
  subagents: [{ id: "sa-1", prompt: "Do the thing", result: "Done" }],
  visibleTurnItems: [
    { visibility: "local", sourceThreadId: THREAD, item: items[0] },
    { visibility: "inherited", sourceThreadId: "thread-parent", item: items[1] },
    { visibility: "inherited", sourceThreadId: THREAD, item: items[2] },
  ],
  turnItems: items,
});
const dedupeProjection = projectionFor([
  { id: "ti-1", type: "user_message", messageId: "msg-1", text: "Hello there" },
  { id: "ti-2", type: "assistant_message", messageId: "msg-1", text: "Hello there" },
  { id: "ti-6", type: "checkpoint", checkpointId: "cp-1", files },
  { id: "ti-10", type: "subagent", subagentId: "sa-1", prompt: "Do the thing", result: "Done" },
]);
const restoreProjection = projectionFor([
  { id: "ti-1", type: "user_message", messageId: "msg-1", text: "", textOmitted: true },
  { id: "ti-2", type: "assistant_message", messageId: "msg-1", text: "", textOmitted: true },
  { id: "ti-6", type: "checkpoint", checkpointId: "cp-1", files: [], filesOmitted: true },
  {
    id: "ti-10",
    type: "subagent",
    subagentId: "sa-1",
    prompt: "",
    promptOmitted: true,
    result: null,
    resultOmitted: true,
  },
]);
const untouchedProjection = projectionFor([
  { id: "ti-3", type: "assistant_message", messageId: "msg-2", text: "item text differs" },
  { id: "ti-14", type: "tool_call" },
  { id: "ti-16", type: "reasoning", text: "x" },
]);

// ID table: run through withRecordIdTable over a pass-through schema, as the wire codecs do.
const idCodec = (container: string | null | undefined) =>
  idTable.withRecordIdTable(Schema.Unknown, () => container);
const idSnapshot = () => ({
  kind: "snapshot",
  snapshotSequence: 7,
  idTable: true,
  projection: {
    thread: { id: "thread-1", projectId: "project-1", title: "T", parentThreadId: null },
    messages: [
      { id: "msg-1", threadId: "thread-1", text: "hi", turnId: "turn-1" },
      { id: "msg-2", threadId: "thread-1", text: "yo", turnId: 42 },
      "not-a-record",
      7,
    ],
    turnItems: [
      {
        id: "ti-1",
        turnId: "turn-1",
        item: { type: "user_message", messageId: "msg-1", nested: { threadId: "thread-1" } },
        relatedIds: ["msg-1", "msg-2", 5, null, true],
        valid: true,
        squid: "not an id key",
      },
    ],
    childIds: ["thread-2", "thread-1"],
    counts: { total: 3, threadId: "thread-1" },
    title: "plain",
    Id: "uppercase key is not an id",
    sequence: 9,
  },
});
const idEncodeCases: Array<{
  name: string;
  container: string | null | undefined;
  encoded: unknown;
}> = [
  { name: "projection_container", container: "projection", encoded: idSnapshot() },
  {
    name: "top_level_records",
    container: null,
    encoded: {
      idTable: true,
      items: [
        { id: "a", parentId: "b" },
        { id: "b", childIds: ["a", "a"] },
      ],
      cursor: { nextId: "a" },
      hasMore: false,
    },
  },
  {
    name: "no_records_kind",
    container: undefined,
    encoded: { kind: "synchronized", idTable: true },
  },
  {
    name: "opted_out",
    container: "projection",
    encoded: (({ idTable: _drop, ...rest }) => rest)(idSnapshot()),
  },
  { name: "id_table_false", container: "projection", encoded: { ...idSnapshot(), idTable: false } },
  {
    name: "container_not_object",
    container: "projection",
    encoded: { kind: "snapshot", idTable: true, projection: [1, 2] },
  },
  { name: "not_an_object", container: "projection", encoded: [1, 2, 3] },
];
const idEncodeResults = idEncodeCases.map(({ name, container, encoded }) => ({
  name,
  container:
    container === undefined
      ? { kind: "none" }
      : container === null
        ? { kind: "topLevel" }
        : { kind: "key", key: container },
  encoded: wire(encoded),
  wire: wire(Schema.encodeUnknownSync(idCodec(container))(structuredClone(encoded))),
}));
const idDecodeCases: Array<{ name: string; container: string | null | undefined; raw: unknown }> = [
  ...idEncodeResults
    .filter((result) => result.name !== "not_an_object")
    .map((result) => ({
      name: `roundtrip_${result.name}`,
      container: idEncodeCases.find((c) => c.name === result.name)!.container,
      raw: result.wire,
    })),
  {
    name: "out_of_range_and_fractional_indexes",
    container: "projection",
    raw: {
      kind: "snapshot",
      ids: ["x", "y"],
      projection: {
        thread: { id: 5, ownerId: 1.5, parentId: 1 },
        rows: [{ childIds: [0, 9, "keep", 1] }],
      },
    },
  },
  {
    name: "in_range_indexes_mixed",
    container: "projection",
    raw: {
      kind: "snapshot",
      ids: ["x", "y", 42],
      projection: {
        thread: { id: 1, parentId: 2, title: 0 },
        rows: [{ childIds: [0, "keep", 1], item: { messageId: 0, item: { turnId: 1 } } }],
      },
    },
  },
  {
    name: "ids_not_array",
    container: "projection",
    raw: { ids: "nope", projection: { thread: { id: 0 } } },
  },
  { name: "no_ids", container: "projection", raw: { projection: { thread: { id: 0 } } } },
  { name: "container_missing", container: "projection", raw: { ids: ["x"], other: { id: 0 } } },
  {
    name: "string_index_untouched",
    container: null,
    raw: { ids: ["x"], items: [{ id: "0", fooIds: ["0", 0] }] },
  },
];
const idDecodeResults = idDecodeCases.map(({ name, container, raw }) => ({
  name,
  container:
    container === undefined
      ? { kind: "none" }
      : container === null
        ? { kind: "topLevel" }
        : { kind: "key", key: container },
  raw: wire(raw),
  // ok:false = the inner codec rejected the expansion (an out-of-range index expands to undefined).
  ...(() => {
    const result = Schema.decodeUnknownResult(idCodec(container))(structuredClone(raw));
    return Result.isSuccess(result) ? { ok: true, decoded: wire(result.success) } : { ok: false };
  })(),
}));

// Socket frames: inline small frames; large frames are described and summarized.
const FRAME_INPUTS = [
  "",
  "a",
  "abcdef",
  "héllo wörld",
  "€€€€",
  "😀😀😀",
  "a😀b€c\u0080d",
  "\u001e",
];
const PART_SIZES = [1, 2, 3, 4, 5, 6, 7, 10, 16];
const splitSmall = FRAME_INPUTS.flatMap((frame) =>
  PART_SIZES.map((partBytes) => ({
    frame,
    partBytes,
    parts: frames.splitSocketFrame(frame, partBytes),
  })),
);
const largeFrameSpecs = [
  { unit: "ab€😀", count: 20_000 },
  { unit: "x", count: 16_384 },
  { unit: "x", count: 16_385 },
  { unit: "x", count: 49_152 },
  { unit: "€", count: 16_384 },
  { unit: "😀", count: 12_288 },
  { unit: '{"_tag":"Chunk","values":["é"]}', count: 5000 },
];
const digest = (value: string) => NodeCrypto.createHash("sha256").update(value).digest("hex");
const splitLarge = largeFrameSpecs.map((spec) => {
  const frame = spec.unit.repeat(spec.count);
  const parts = frames.splitSocketFrame(frame) as string[];
  return {
    ...spec,
    frameSha256: digest(frame),
    parts: parts.map((part) => ({
      utf16Length: part.length,
      utf8Bytes: Buffer.byteLength(part),
      sha256: digest(part),
    })),
  };
});
// Join: drive the real client wrapper with a fake reader that yields the given frames.
const joinFrames = async (incoming: ReadonlyArray<string>) => {
  const fake = Socket.make({
    reader: Effect.succeed({ upgrade: undefined, pull: Effect.succeed(incoming) }),
    writer: Effect.die("unused"),
  });
  return runPromise<string[]>(
    Effect.gen(function* () {
      const reader = yield* frames.joinSocketFrameParts(fake).reader;
      return yield* reader.pull;
    }),
  );
};
const joinCases: string[][] = [
  ["plain"],
  ["\u001epart-1 ", "\u001epart-2 ", "last"],
  ["\u001e", "x"],
  ["\u001ehalf", "whole", "next"],
  [...(frames.splitSocketFrame("abc😀€def", 4) as string[]), "after"],
  ["\u001etrailing-part"],
];
const joinResults = [];
for (const incoming of joinCases)
  joinResults.push({ incoming, outgoing: await joinFrames(incoming) });

// Changed files: crafted edge cases plus an even sample of this repo's real paths.
const CRAFTED_PATHS = [
  "src/MockClock.ts",
  "src/Mockup.ts",
  "src/mocks.ts",
  "src/Fakes-data.ts",
  "src/fakeit.ts",
  "src/FooTest.java",
  "src/Latest.java",
  "src/FooTests.kt",
  "src/FooSpec.scala",
  "src/foospec.scala",
  "requirements-dev.txt",
  "constraints.txt",
  "CMakeLists.txt",
  "robots.txt",
  "llms.txt",
  "LLMS.TXT",
  "notes.txt",
  "README.md",
  "docs/guide.MDX",
  "x.rst",
  "a.adoc",
  "a.markdown",
  "x.marKdown",
  "a\\b.test.ts",
  "src/__generated__/x.ts",
  "Generated/x.ts",
  "Cargo.lock",
  "CARGO.LOCK",
  "go.sum",
  "x.pb.go",
  "x_pb2.py",
  "x_pb2_grpc.py",
  "x.pb.cc",
  "x.min.js",
  "x.MIN.CSS",
  "a.d.mts.map",
  "a.js.map",
  "a.css.map",
  "a.ts.map",
  "x.generated.ts",
  "x.gen.go",
  "x.g.dart",
  "test_foo.py",
  "foo_test.go",
  "foo_tests.rs",
  "foo_spec.rb",
  "conftest.py",
  "vitest.setup.ts",
  "jest.setup.js",
  "Foo.stories.tsx",
  "Foo.ſtories.tsx",
  "a.spec-d.ts",
  "a.test-d.mts",
  "a.cy.ts",
  "cypress/x.ts",
  "E2E/flow.ts",
  "evals/x.ts",
  "FIXTURES/a.ts",
  "fixture/a.ts",
  "fixtures.ts",
  "Fixture.ts",
  "Fixturez.ts",
  "stub.ts",
  "Stubs_x.ts",
  "__snapshots__/a.ts",
  "a.snap",
  "a.mock.ts",
  "a.fixtures.json",
  "a.fake.ts",
  "testdata/x.go",
  "src/test/x.ts",
  "src/tests/",
  "",
  "/",
  "dir/",
  "ünïcode/Test.java",
  "Ünïcode/ÉVALS/x.ts",
  "İmage/x.ts",
  "a/b/c/package-lock.json",
  "PNPM-LOCK.YAML",
  "bun.lockb",
  "x.test.ts.snap",
  "Mock",
  "mocks",
  "Mock.",
  "MockS.ts",
  "src/spec/x.ts",
  "a.eval.ts",
  "a.e2e.ts",
];
const repoPaths = NodeChildProcess.execFileSync("git", ["ls-files"], {
  cwd: ROOT,
  encoding: "utf8",
  maxBuffer: 256 * 1024 * 1024,
})
  .split("\n")
  .filter((path) => path !== "" && !path.startsWith(".repos/") && !path.startsWith("rust/"))
  .sort();
// Sample by a stable per-path hash (~1/26 of paths) so adding or removing files elsewhere in
// the repo does not reshuffle which paths are sampled.
const sampledRepoPaths = repoPaths.filter(
  (path) => NodeCrypto.createHash("sha256").update(path).digest().readUInt32BE(0) % 26 === 0,
);
const classifyResults = [...CRAFTED_PATHS, ...sampledRepoPaths].map((path) => ({
  path,
  kind: changed.classifyChangedFile(path),
  isTest: changed.isTestChangedFile(path),
}));
const summarizeInput = classifyResults.slice(0, 60).map(({ path }, index) => ({
  path,
  additions: (index * 7) % 13,
  deletions: (index * 5) % 11,
}));

const ENDPOINT_URLS = [
  "http://localhost:3773",
  "https://example.com/path?q=1#h",
  "ws://192.168.1.5:3773/ws",
  "wss://host.tail1234.ts.net",
  "ws://host:80/",
  "wss://host:443/x",
  "ws://host:443/",
  "http://host:443/",
  "https://host:80/",
  "HTTP://EXAMPLE.COM:80/",
  "https://[::1]:443/",
  "http://user:pw@host:8080/x",
  "https://bücher.example/",
  "  https://padded.example  ",
  "ftp://example.com",
  "file:///tmp",
  "not a url",
  "",
];
const tryCall = (fn: () => unknown) => {
  try {
    return { ok: true, output: fn() };
  } catch (error) {
    return { ok: false, error: String((error as Error).message ?? error) };
  }
};
const endpointProvider = {
  id: "tailscale",
  label: "Tailscale",
  kind: "private-network",
  isAddon: false,
};
const createEndpointInputs: Array<Record<string, unknown>> = [
  {
    id: "lan",
    label: "LAN",
    provider: endpointProvider,
    httpBaseUrl: "http://192.168.1.5:3773/x",
    reachability: "lan",
    source: "server",
  },
  {
    id: "ts",
    label: "TS",
    provider: endpointProvider,
    httpBaseUrl: "wss://host.ts.net",
    reachability: "private-network",
    source: "desktop-addon",
    status: "unknown",
    isDefault: true,
    description: "Tailnet",
  },
  {
    id: "pub",
    label: "Public",
    provider: endpointProvider,
    httpBaseUrl: "https://example.com",
    reachability: "public",
    hostedHttpsCompatibility: "mixed-content-blocked",
    source: "user",
    isDefault: false,
  },
  {
    id: "pub2",
    label: "Public",
    provider: endpointProvider,
    httpBaseUrl: "https://example.com",
    reachability: "public",
    source: "user",
  },
  {
    id: "bad",
    label: "Bad",
    provider: endpointProvider,
    httpBaseUrl: "ftp://x",
    reachability: "public",
    source: "user",
  },
];

writeGolden("wire/shared_pure.json", {
  ...header(PURE_SOURCES),
  notes: [
    "Values are the JSON wire form (JSON.parse(JSON.stringify(x))), key order included.",
    "dedupe source maps: messages[id] = text, checkpoints[id] = files, subagents[id] = record; a missing id means the lookup returns undefined.",
    "idTable cases ran through withRecordIdTable(Schema.Unknown, () => container); container.kind none = callback returned undefined, topLevel = null.",
    "socketFrames.splitLarge used the default 48 KiB part size and is summarized per part; the frame is unit.repeat(count).",
  ],
  dedupedBodies: {
    source: sourceSpec,
    dedupeSubagentBodies: subagentPairs.map(([value, previous]) => ({
      value,
      previous: previous ?? null,
      output: wire(deduped.dedupeSubagentBodies(value, previous)),
    })),
    restoreSubagentBodies: restorePairs.map(([value, previous]) => ({
      value,
      previous: previous ?? null,
      output: wire(deduped.restoreSubagentBodies(value, previous)),
    })),
    dedupeTurnItemBodies: turnItemInputs.map((item) => ({
      item: wire(item),
      output: wire(deduped.dedupeTurnItemBodies(item, sourceFromSpec(sourceSpec))),
    })),
    restoreTurnItemBodies: restoreInputs.map((item) => ({
      item: wire(item),
      output: wire(deduped.restoreTurnItemBodies(item, sourceFromSpec(sourceSpec))),
    })),
    dedupeSnapshotBodies: [dedupeProjection, untouchedProjection].map((projection) => ({
      projection: wire(projection),
      output: wire(deduped.dedupeSnapshotBodies(projection)),
    })),
    restoreSnapshotBodies: [restoreProjection, untouchedProjection].map((projection) => ({
      projection: wire(projection),
      output: wire(deduped.restoreSnapshotBodies(projection)),
    })),
  },
  idTable: { encode: idEncodeResults, decode: idDecodeResults },
  socketFrames: {
    queryParam: frames.SOCKET_FRAME_PARTS_QUERY_PARAM,
    defaultPartBytes: 48 * 1024,
    partPrefix: "\u001e",
    partReceivedFrame: '{"_tag":"Pong"}',
    splitSmall,
    splitLarge,
    join: joinResults,
  },
  changedFileKind: {
    classify: classifyResults,
    summarize: { files: summarizeInput, output: changed.summarizeChangedFiles(summarizeInput) },
  },
  advertisedEndpoint: {
    normalizeHttpBaseUrl: ENDPOINT_URLS.map((input) => ({
      input,
      ...tryCall(() => endpoint.normalizeHttpBaseUrl(input)),
    })),
    deriveWsBaseUrl: ENDPOINT_URLS.map((input) => ({
      input,
      ...tryCall(() => endpoint.deriveWsBaseUrl(input)),
    })),
    createAdvertisedEndpoint: createEndpointInputs.map((input) => ({
      input,
      ...tryCall(() => wire(endpoint.createAdvertisedEndpoint(input))),
    })),
  },
});

const SQLITE_SOURCE = "apps/server/src/persistence/Sqlite.ts";
const MIGRATIONS_SOURCE = "apps/server/src/persistence/Migrations.ts";
const sqliteSource = NodeFS.readFileSync(NodePath.join(ROOT, SQLITE_SOURCE), "utf8");
const walLimit = Number(
  /const WAL_SIZE_LIMIT_BYTES = ([\d\s*]+);/
    .exec(sqliteSource)?.[1]!
    .split("*")
    .reduce((product, factor) => product * Number(factor.trim()), 1),
);
// Pull the setup statements out of Sqlite.ts in order, so drift there fails this script loudly.
const pragmaStatements = [...sqliteSource.matchAll(/sql(?:\.unsafe\()?`(PRAGMA [^`]+)`/g)].map(
  ([, statement]) => statement!.replace("${WAL_SIZE_LIMIT_BYTES}", String(walLimit)),
);
const EXPECTED_PRAGMAS = [
  "busy_timeout",
  "foreign_keys",
  "auto_vacuum",
  "journal_mode",
  "synchronous",
  "checkpoint_fullfsync",
  "temp_store",
  "journal_size_limit",
];
const pragmaNames = pragmaStatements.map((statement) => /^PRAGMA (\w+)/.exec(statement)![1]);
if (JSON.stringify(pragmaNames) !== JSON.stringify(EXPECTED_PRAGMAS)) {
  throw new Error(`Sqlite.ts PRAGMAs changed: ${pragmaNames.join(", ")}`);
}

const Sqlite = await repoModule(SQLITE_SOURCE);
const Migrations = await repoModule(MIGRATIONS_SOURCE);
const tempDir = NodeFS.mkdtempSync(NodePath.join(NodeOS.tmpdir(), "t3-golden-sqlite-"));
const dbPath = NodePath.join(tempDir, "statev2.sqlite");
try {
  await runPromise(
    Effect.void.pipe(
      Effect.provide(Sqlite.layerFromPath(dbPath)),
      Effect.provide(NodeServices.layer),
    ),
  );
  const db = new NodeSqlite.DatabaseSync(dbPath);
  // The server's setup ran on its own connections; re-apply it here so per-connection values read back.
  for (const statement of pragmaStatements) db.exec(statement);
  const pragmaValues = Object.fromEntries(
    EXPECTED_PRAGMAS.map((name) => {
      const row = db.prepare(`PRAGMA ${name}`).get() as Record<string, unknown>;
      return [name, Object.values(row)[0]];
    }),
  );
  const schemaRows = db
    .prepare(
      "SELECT type, name, tbl_name AS tblName, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
    )
    .all();
  const migrations = db
    .prepare("SELECT migration_id AS id, name FROM effect_sql_migrations ORDER BY migration_id")
    .all();
  const ledgerSql = (
    db.prepare("SELECT sql FROM sqlite_master WHERE name = 'effect_sql_migrations'").get() as {
      sql: string;
    }
  ).sql;
  db.exec("PRAGMA wal_checkpoint(TRUNCATE)");
  db.close();
  const manifest = (Migrations.migrationManifest as ReadonlyArray<readonly [number, string]>).map(
    ([id, name]) => ({ id, name }),
  );
  if (JSON.stringify(manifest) !== JSON.stringify(migrations)) {
    throw new Error("Recorded migrations differ from migrationManifest");
  }
  // VACUUM INTO writes a compact rollback-journal copy that opens without -wal/-shm files.
  const target = NodePath.join(GOLDEN, "sqlite/reference_statev2.sqlite");
  NodeFS.mkdirSync(NodePath.dirname(target), { recursive: true });
  NodeFS.rmSync(target, { force: true });
  const source = new NodeSqlite.DatabaseSync(dbPath);
  source.exec(`VACUUM INTO '${target.replaceAll("'", "''")}'`);
  source.close();
  console.log("wrote rust/golden/sqlite/reference_statev2.sqlite");

  writeGolden("sqlite/schema_reference.json", {
    ...header([SQLITE_SOURCE, MIGRATIONS_SOURCE]),
    notes: [
      "pragmas.statements are Sqlite.ts makeLayerSetup's PRAGMAs in order; auto_vacuum only runs on a database with no tables.",
      "pragmas.readBack are the values after running those statements on a fresh connection to the migrated file.",
      "reference_statev2.sqlite is a VACUUM INTO copy (journal_mode delete) of a database migrated by Sqlite.layerFromPath; copy it before opening read-write.",
      "Regenerate with: node rust/scripts/export-wave1a-goldens.ts (runs Sqlite.layerFromPath on a temp path, never ~/.t3).",
    ],
    pragmas: { statements: pragmaStatements, readBack: pragmaValues, walSizeLimitBytes: walLimit },
    migrationLedger: { table: "effect_sql_migrations", sql: ledgerSql },
    migrations,
    schema: schemaRows,
  });
} finally {
  NodeFS.rmSync(tempDir, { recursive: true, force: true });
}
