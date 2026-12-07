// Wave 3C golden fixtures. Every expected output comes from running the repo's real TS modules:
// the shared keybinding parsers, compiler and default merge that `server.getConfig`,
// `server.upsertKeybinding` and `server.removeKeybinding` resolve rules with.
// Run from the repo root:
//   node rust/scripts/export-wave3c-goldens.ts
import { makeHeader, repoModule, wire, writeGolden } from "./golden-engine.ts";

const header = makeHeader("rust/scripts/export-wave3c-goldens.ts");
const SHARED_SOURCE = "packages/shared/src/keybindings.ts";
const SERVER_SOURCE = "apps/server/src/keybindings.ts";
const CONTRACTS_SOURCE = "packages/contracts/src/keybindings.ts";

const Shared = await repoModule(SHARED_SOURCE);
const Contracts = await repoModule(CONTRACTS_SOURCE);

const shortcutInputs = [
  "mod+b",
  "Mod+Shift+K",
  "ctrl+alt+delete",
  "cmd+k",
  "meta+k",
  "shift+f6",
  "mod+[",
  "mod+]",
  "mod+enter",
  "mod+alt+enter",
  "escape",
  "esc",
  "space",
  "mod+space",
  "mod+plus",
  "mod+=",
  "mod+-",
  "mod+shift+?",
  "mod+shift+/",
  "alt+arrowup",
  "up",
  "mod+1",
  "",
  "mod+",
  "+",
  "mod++",
  "ctrl+ctrl+k",
  "hyper+k",
  "mod+shift+a+b",
  " mod + k ",
  "option+k",
  "control+k",
  "f12",
  "mod+backspace",
  "tab",
  "shift+tab",
];

const whenInputs = [
  "terminalFocus",
  "!terminalFocus",
  "composerFocus && draftThreadRoute",
  "a&&b",
  "a || b && !c",
  "(a || b) && c",
  "!(a && b)",
  "a && (b || !c)",
  "",
  "&&",
  "a &&",
  "(a",
  "a)",
  "true",
  "false",
  "a.b",
  "a-b",
  "!!a",
];

const shortcuts = shortcutInputs.map((input) => ({
  input,
  output: wire(Shared.parseKeybindingShortcut(input)),
}));
const whens = whenInputs.map((input) => ({
  input,
  output: wire(Shared.parseKeybindingWhenExpression(input)),
}));

const ruleInputs = [
  { key: "mod+k", command: "commandPalette.toggle" },
  { key: "mod+shift+k", command: "terminal.toggle", when: "!terminalFocus" },
  { key: "not a key+++", command: "terminal.toggle" },
  { key: "mod+j", command: "terminal.toggle", when: "(" },
  { key: "f6", command: "workspace.focusNext", when: "a || b && !c" },
];
const rules = ruleInputs.map((input) => ({
  input,
  output: wire(Shared.compileResolvedKeybindingRule(input)),
}));

const customSets = [
  [],
  [{ key: "mod+shift+j", command: "terminal.toggle" }],
  [
    { key: "mod+shift+b", command: "sidebar.toggle" },
    { key: "mod+alt+x", command: "commandPalette.toggle", when: "!terminalFocus" },
  ],
];
const merges = customSets.map((custom) => {
  const resolved = Shared.compileResolvedKeybindingsConfig(custom);
  return {
    input: custom,
    resolved: wire(resolved),
    output: wire(Shared.mergeWithDefaultKeybindings(resolved)),
  };
});

writeGolden("settings/keybindings.json", {
  ...header([SHARED_SOURCE, SERVER_SOURCE, CONTRACTS_SOURCE]),
  maxKeybindingsCount: Contracts.MAX_KEYBINDINGS_COUNT,
  defaultRules: wire(Shared.DEFAULT_KEYBINDINGS),
  defaultResolved: wire(Shared.DEFAULT_RESOLVED_KEYBINDINGS),
  shortcuts,
  whens,
  rules,
  merges,
});
console.log(
  `settings/keybindings.json: ${shortcuts.length} shortcuts, ${whens.length} whens, ${rules.length} rules, ${merges.length} merges, ${Shared.DEFAULT_KEYBINDINGS.length} defaults`,
);
