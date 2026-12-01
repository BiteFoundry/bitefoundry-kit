import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const CRATES_DIR = join(ROOT, "crates");
const CATALOG_PATH = join(ROOT, "CATALOG.md");
const BEGIN = "<!-- BEGIN_CATALOG_INDEX -->";
const END = "<!-- END_CATALOG_INDEX -->";

function parseCargoToml(text) {
  let section = "";
  let name = "";
  let description = "";
  const defaults = new Set();
  const features = [];
  for (const line of text.split(/\r?\n/)) {
    const sec = line.match(/^\[([^\]]+)\]/);
    if (sec) {
      section = sec[1].trim();
      continue;
    }
    if (section === "package") {
      const nm = line.match(/^name\s*=\s*"([^"]+)"/);
      if (nm) name = nm[1];
      const dm = line.match(/^description\s*=\s*"([^"]+)"/);
      if (dm) description = dm[1];
    } else if (section === "features") {
      const def = line.match(/^default\s*=\s*\[([^\]]*)\]/);
      if (def) {
        for (const m of def[1].matchAll(/"([^"]+)"/g)) defaults.add(m[1]);
        continue;
      }
      const fm = line.match(/^([a-zA-Z0-9_-]+)\s*=/);
      if (fm) features.push(fm[1]);
    }
  }
  return {
    name,
    description,
    features: features.map((f) => (defaults.has(f) ? `\`${f}\` (default)` : `\`${f}\``)),
  };
}

function parsePublicMods(libRs) {
  const mods = [];
  for (const line of libRs.split(/\r?\n/)) {
    const m = line.match(/^pub\s+mod\s+([a-zA-Z0-9_]+)\s*;/);
    if (m) mods.push(`\`${m[1]}\``);
  }
  return mods;
}

function buildIndex() {
  const dirs = readdirSync(CRATES_DIR, { withFileTypes: true })
    .filter((d) => d.isDirectory())
    .map((d) => d.name)
    .sort();
  const rows = [
    "| Crate | Features | Public Modules (`src/lib.rs`) | Description |",
    "|---|---|---|---|",
  ];
  for (const dir of dirs) {
    const toml = readFileSync(join(CRATES_DIR, dir, "Cargo.toml"), "utf8");
    const libRs = readFileSync(join(CRATES_DIR, dir, "src", "lib.rs"), "utf8");
    const { name, description, features } = parseCargoToml(toml);
    const mods = parsePublicMods(libRs);
    rows.push(
      `| \`${name || dir}\` | ${features.join(", ") || "—"} | ${mods.join(", ") || "—"} | ${description.replaceAll("|", "\\|")} |`,
    );
  }
  return `${BEGIN}\n${rows.join("\n")}\n${END}`;
}

const check = process.argv.includes("--check");
const raw = readFileSync(CATALOG_PATH, "utf8");
const normalized = raw.replace(/\r\n/g, "\n");
const blockRe = new RegExp(`${BEGIN}[\\s\\S]*?${END}`);
if (!blockRe.test(normalized)) {
  console.error(`Missing ${BEGIN} ... ${END} markers in CATALOG.md`);
  process.exit(1);
}
const expected = normalized.replace(blockRe, () => buildIndex());

if (check) {
  if (raw !== expected) {
    console.error("CATALOG.md is out of date. Run: node scripts/sync-catalog.mjs");
    process.exit(1);
  }
  console.log("CATALOG.md is up to date.");
} else {
  writeFileSync(CATALOG_PATH, expected, "utf8");
  console.log("Updated CATALOG.md.");
}
