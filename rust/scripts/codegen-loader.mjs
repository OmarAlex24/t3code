// ESM loader hooks for schema extraction. They model bundler resolution (extensionless TS/TSX,
// Vite's `~` web alias, assets, and platform-only packages) so codegen evaluates the repository's
// real schema expressions instead of copying or re-declaring them.
import * as NodeFS from "node:fs";
import * as NodeModule from "node:module";
import * as NodePath from "node:path";
import * as NodeURL from "node:url";

const ROOT = NodePath.resolve(NodePath.dirname(NodeURL.fileURLToPath(import.meta.url)), "../..");
const vitePlusRequire = NodeModule.createRequire(NodeModule.createRequire(ROOT + "/").resolve("vite-plus"));
const { transformSync } = vitePlusRequire("oxc-transform");

const schemaExportMapPath = process.env.T3_CODEGEN_SCHEMA_EXPORT_MAP;
const schemaExportMap = schemaExportMapPath && NodeFS.existsSync(schemaExportMapPath)
  ? JSON.parse(NodeFS.readFileSync(schemaExportMapPath, "utf8"))
  : {};

const TS_EXTENSIONS = [".ts", ".tsx", ".mts", ".cts"];
const JS_EXTENSIONS = [".js", ".jsx", ".mjs", ".cjs"];
const RESOLVE_EXTENSIONS = [...TS_EXTENSIONS, ...JS_EXTENSIONS, ".json"];
const ASSET_EXTENSIONS = new Set([
  ".css",
  ".scss",
  ".sass",
  ".less",
  ".svg",
  ".png",
  ".jpg",
  ".jpeg",
  ".gif",
  ".webp",
  ".avif",
  ".ico",
  ".woff",
  ".woff2",
  ".ttf",
  ".otf",
  ".mp3",
  ".mp4",
  ".webm",
  ".wav",
  ".wasm",
]);

const PLATFORM_STUBS = new Set([
  "electron",
  "react-native",
  "gt-react-native",
  "react-native-nitro-modules",
  "react-native-worklets",
  "react-native-reanimated",
  "react-native-gesture-handler",
  "react-native-safe-area-context",
  "react-native-screens",
  "expo",
  "expo-constants",
  "expo-file-system",
  "expo-secure-store",
  "expo-sqlite",
  "expo-notifications",
  "expo-device",
  "expo-haptics",
  "expo-linking",
  "expo-sharing",
  "expo-store-review",
  "expo-updates",
  "expo-clipboard",
  "electron-updater",
  "expo-image-picker",
  "expo-media-library",
  "expo-av",
]);

function pathExists(path) {
  try {
    return NodeFS.statSync(path).isFile();
  } catch {
    return false;
  }
}

function directoryExists(path) {
  try {
    return NodeFS.statSync(path).isDirectory();
  } catch {
    return false;
  }
}

function resolveFileCandidate(candidate) {
  if (pathExists(candidate)) return candidate;
  const extension = NodePath.extname(candidate);
  const swapped = [];
  if (extension === ".js") swapped.push(candidate.replace(/\.js$/, ".ts"), candidate.replace(/\.js$/, ".tsx"));
  if (extension === ".jsx") swapped.push(candidate.replace(/\.jsx$/, ".tsx"));
  for (const path of swapped) if (pathExists(path)) return path;
  for (const ext of RESOLVE_EXTENSIONS) {
    if (pathExists(candidate + ext)) return candidate + ext;
  }
  if (directoryExists(candidate)) {
    for (const ext of RESOLVE_EXTENSIONS) {
      const index = NodePath.join(candidate, `index${ext}`);
      if (pathExists(index)) return index;
    }
  }
  return null;
}

function fileUrl(path) {
  return NodeURL.pathToFileURL(path).href;
}

function resolveNodeModulesCandidate(specifier, parentURL) {
  if (!parentURL?.startsWith("file:") || specifier.startsWith(".") || specifier.startsWith("/")) return null;
  let directory = NodePath.dirname(NodeURL.fileURLToPath(parentURL));
  while (directory.startsWith(ROOT)) {
    const candidate = resolveFileCandidate(NodePath.join(directory, "node_modules", specifier));
    if (candidate) return candidate;
    const parent = NodePath.dirname(directory);
    if (parent === directory) break;
    directory = parent;
  }
  return null;
}

function resolveWorkspaceAlias(specifier, parentURL) {
  if (!specifier.startsWith("~/") || !parentURL?.startsWith("file:")) return null;
  const parentPath = NodeURL.fileURLToPath(parentURL);
  if (!parentPath.startsWith(`${ROOT}/apps/web/`)) return null;
  return resolveFileCandidate(NodePath.join(ROOT, "apps/web/src", specifier.slice(2)));
}

function resolveLocal(specifier, parentURL) {
  if (!parentURL?.startsWith("file:")) return null;
  const parentPath = NodeURL.fileURLToPath(parentURL);
  const aliased = resolveWorkspaceAlias(specifier, parentURL);
  if (aliased) return aliased;
  if (!specifier.startsWith("./") && !specifier.startsWith("../") && !specifier.startsWith("/")) return null;
  const base = specifier.startsWith("/")
    ? specifier
    : NodePath.resolve(NodePath.dirname(parentPath), specifier);
  return resolveFileCandidate(base);
}


function importedNames(importerUrl, specifier) {
  if (!importerUrl?.startsWith("file:")) return [];
  let source = "";
  try {
    source = NodeFS.readFileSync(NodeURL.fileURLToPath(importerUrl), "utf8");
  } catch {
    return [];
  }
  const escaped = specifier.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const names = new Set();
  const patterns = [
    new RegExp(`import\\s+([^;]*?)\\s+from\\s*["']${escaped}["']`, "g"),
    new RegExp(`export\\s+([^;]*?)\\s+from\\s*["']${escaped}["']`, "g"),
  ];
  for (const pattern of patterns) {
    for (const match of source.matchAll(pattern)) {
      const braces = /\{([\s\S]*?)\}/.exec(match[1]);
      if (!braces) continue;
      for (const part of braces[1].split(",")) {
        const name = part.trim().split(/\s+as\s+/, 1)[0]?.trim();
        if (name && /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(name)) names.add(name);
      }
    }
  }
  return [...names];
}

function nitroExportName(specifier) {
  if (!specifier.startsWith("#nitro/")) return "";
  const base = specifier.slice("#nitro/".length).replace(/[^A-Za-z0-9_$].*$/, "");
  return /^[A-Za-z_$][A-Za-z0-9_$]*$/.test(base) ? base : "";
}

function stubSource(specifier, importerUrl) {
  // Platform packages are implementation dependencies, not schema inputs. A permissive callable
  // value is enough for module evaluation; schema ASTs still come from the repository source.
  const dynamicExports = importedNames(importerUrl, specifier)
    .filter((name) => !/^(default|app|AppState|Appearance|BrowserWindow|clipboard|contextBridge|desktopCapturer|dialog|globalShortcut|ipcMain|ipcRenderer|nativeImage|nativeTheme|powerMonitor|screen|session|shell|systemPreferences|Tray|Menu|Notification|webContents|Platform|NativeModules|NativeEventEmitter|TurboModuleRegistry|Dimensions|PixelRatio|AccessibilityInfo|Keyboard|Linking|Share|StyleSheet|useColorScheme|useWindowDimensions|View|Text|Pressable|ScrollView|FlatList|TextInput|Image|ActivityIndicator|Animated|Easing|Modal|RefreshControl|SectionList|Switch|Alert|DeviceEventEmitter|LogBox|PermissionsAndroid|BackHandler|InteractionManager|LayoutAnimation|UIManager|findNodeHandle|unstable_batchedUpdates)$/.test(name))
    .map((name) => `export const ${name} = stubValue;`)
    .join("\n");
  const nitroExport = nitroExportName(specifier);
  return `const stubTarget = function () {};
const stubValue = new Proxy(stubTarget, {
  get: (target, key) => key === Symbol.toPrimitive ? () => "" : stubValue,
  apply: () => stubValue,
  construct: () => ({}),
});
export default stubValue;
export const app = stubValue;
export const AppState = stubValue;
export const Appearance = stubValue;
export const BrowserWindow = stubValue;
export const clipboard = stubValue;
export const contextBridge = stubValue;
export const desktopCapturer = stubValue;
export const dialog = stubValue;
export const globalShortcut = stubValue;
export const ipcMain = stubValue;
export const ipcRenderer = stubValue;
export const nativeImage = stubValue;
export const nativeTheme = stubValue;
export const powerMonitor = stubValue;
export const screen = stubValue;
export const session = stubValue;
export const shell = stubValue;
export const systemPreferences = stubValue;
export const Tray = stubValue;
export const Menu = stubValue;
export const Notification = stubValue;
export const webContents = stubValue;
export const Platform = stubValue;
export const NativeModules = stubValue;
export const NativeEventEmitter = stubValue;
export const EventEmitter = stubValue;
export const TurboModuleRegistry = stubValue;
export const Dimensions = stubValue;
export const PixelRatio = stubValue;
export const AccessibilityInfo = stubValue;
export const Keyboard = stubValue;
export const Linking = stubValue;
export const Share = stubValue;
export const StyleSheet = stubValue;
export const useColorScheme = stubValue;
export const useWindowDimensions = stubValue;
export const View = stubValue;
export const Text = stubValue;
export const Pressable = stubValue;
export const ScrollView = stubValue;
export const FlatList = stubValue;
export const TextInput = stubValue;
export const Image = stubValue;
export const ActivityIndicator = stubValue;
export const Animated = stubValue;
export const Easing = stubValue;
export const Modal = stubValue;
export const RefreshControl = stubValue;
export const SectionList = stubValue;
export const Switch = stubValue;
export const Alert = stubValue;
export const DeviceEventEmitter = stubValue;
export const LogBox = stubValue;
export const PermissionsAndroid = stubValue;
export const BackHandler = stubValue;
export const InteractionManager = stubValue;
export const LayoutAnimation = stubValue;
export const UIManager = stubValue;
export const findNodeHandle = stubValue;
export const unstable_batchedUpdates = stubValue;
${dynamicExports}
${nitroExport && nitroExport !== "Linking" && nitroExport !== "EventEmitter" ? `export const ${nitroExport} = stubValue;` : ""}
`;
}

function declaredTopLevel(source, name) {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`(?:^|\\n)(?:const|let|var|class|function)\\s+${escaped}\\b`).test(source);
}

function alreadyExported(source, name) {
  const escaped = name.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`(?:^|\\n)export\\s+(?:const|let|var|class|function)\\s+${escaped}\\b`).test(source)
    || new RegExp(`(?:^|\\n)export\\s*\\{[^}]*\\b${escaped}\\b[^}]*\\}`).test(source);
}

function injectSchemaExports(source, path) {
  const relative = NodePath.relative(ROOT, path).replaceAll(NodePath.sep, "/");
  const names = schemaExportMap[relative] ?? [];
  const missing = names.filter((name) => declaredTopLevel(source, name) && !alreadyExported(source, name));
  if (missing.length === 0) return source;
  return `${source}\nexport { ${[...new Set(missing)].join(", ")} };\n`;
}

function transformTypescript(path, source) {
  const injected = injectSchemaExports(source, path);
  const rewritten = injected
    .replaceAll("import.meta.env", "globalThis.__T3_CODEGEN_IMPORT_META_ENV__")
    .replaceAll("import.meta.hot", "undefined");
  const result = transformSync(path, rewritten, {
    target: "es2022",
    sourceType: "module",
  });
  if (result.errors?.length) {
    throw new Error(result.errors.map((error) => error.message ?? String(error)).join("; "));
  }
  return result.code;
}

export async function resolve(specifier, context, nextResolve) {
  if (PLATFORM_STUBS.has(specifier) || specifier.startsWith("electron/") || specifier.startsWith("#nitro/")) {
    const importer = context.parentURL ? `?importer=${encodeURIComponent(context.parentURL)}` : "";
    return { url: `codegen-stub:${encodeURIComponent(specifier)}${importer}`, shortCircuit: true };
  }
  if (/[?](?:url|worker|raw)(?:&|$)/.test(specifier)) {
    return { url: `codegen-asset:${encodeURIComponent(specifier)}`, shortCircuit: true };
  }
  if (specifier === "@pierre/words/core") {
    return { url: fileUrl(NodePath.join(ROOT, "apps/web/node_modules/@pierre/words/dist/core.js")), shortCircuit: true };
  }
  if (specifier === "@pierre/words/wasm") {
    return { url: fileUrl(NodePath.join(ROOT, "apps/web/node_modules/@pierre/words/dist/words.wasm.mjs")), shortCircuit: true };
  }
  const extension = NodePath.extname(specifier.split(/[?#]/, 1)[0]).toLowerCase();
  if (ASSET_EXTENSIONS.has(extension)) {
    return { url: `codegen-asset:${encodeURIComponent(specifier)}`, shortCircuit: true };
  }
  const local = resolveLocal(specifier, context.parentURL);
  if (local) return { url: fileUrl(local), shortCircuit: true };
  try {
    return await nextResolve(specifier, context);
  } catch (error) {
    const fallback = resolveNodeModulesCandidate(specifier, context.parentURL);
    if (fallback) return { url: fileUrl(fallback), shortCircuit: true };
    throw error;
  }
}

export async function load(url, context, nextLoad) {
  if (url.startsWith("codegen-stub:")) {
    const [encodedSpecifier, query] = url.slice("codegen-stub:".length).split("?", 2);
    const importer = new URLSearchParams(query ?? "").get("importer") ?? undefined;
    return {
      format: "module",
      shortCircuit: true,
      source: stubSource(decodeURIComponent(encodedSpecifier), importer),
    };
  }
  if (url.startsWith("codegen-asset:")) {
    return { format: "module", shortCircuit: true, source: "export default {};\n" };
  }
  if (!url.startsWith("file:")) return nextLoad(url, context);
  const path = NodeURL.fileURLToPath(url);
  const extension = NodePath.extname(path);
  if (TS_EXTENSIONS.includes(extension)) {
    return {
      format: "module",
      shortCircuit: true,
      source: transformTypescript(path, NodeFS.readFileSync(path, "utf8")),
    };
  }
  if (extension === ".json") {
    const json = NodeFS.readFileSync(path, "utf8");
    return { format: "module", shortCircuit: true, source: `export default ${json};\n` };
  }
  return nextLoad(url, context);
}
