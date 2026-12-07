/**
 * @file scripts/gen-third-party.mjs
 * @brief Generates license notices for the Rust crates linked into miru.exe and the npm packages bundled
 *        into the frontend: LICENSES/THIRD_PARTY_RUST.txt and LICENSES/THIRD_PARTY_NPM.txt.
 *
 * Usage (repository root, after `npm install`): node scripts/gen-third-party.mjs
 * Only package names, versions, license expressions, repository URLs and the packages' own license
 * files are written. Local paths are never written.
 */
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const LICENSE_FILE = /^(licen[cs]e|copying|notice|copyright|unlicense|authors)([-._].*)?$/i;
const RULE = "=".repeat(80);
const THIN = "-".repeat(80);

const licenseTexts = (dir, extra) =>
  [...new Set([...readdirSync(dir).filter((f) => LICENSE_FILE.test(f) && !/\.(rs|js|ts|json|html)$/i.test(f)), ...(extra ? [extra] : [])])]
    .filter((f) => existsSync(join(dir, f)))
    .sort()
    .map((f) => ({ file: f, text: readFileSync(join(dir, f), "utf8").replace(/\r\n/g, "\n").trim() }));

/** Groups identical license texts so each text is printed once with the packages that use it. */
function render(title, intro, packages) {
  const groups = new Map();
  for (const p of packages) {
    for (const t of p.texts) {
      const key = createHash("sha256").update(t.text.replace(/\s+/g, " ")).digest("hex");
      const g = groups.get(key) ?? { text: t.text, users: [] };
      g.users.push(`${p.name} ${p.version} (${t.file})`);
      groups.set(key, g);
    }
  }
  const table = packages
    .map((p) => `${p.name} ${p.version} | ${p.license || "UNKNOWN"} | ${p.repository || "-"}${p.texts.length ? "" : " | license file not shipped in package, see repository"}`)
    .join("\n");
  const texts = [...groups.values()]
    .map((g) => `${RULE}\nUsed by:\n${g.users.map((u) => `  ${u}`).join("\n")}\n${THIN}\n\n${g.text}\n`)
    .join("\n");
  return `${title}\n${RULE}\n\n${intro}\n\nPackage | License | Repository\n${THIN}\n${table}\n\n${texts}`;
}

// ---- Rust crates: normal (non-dev, non-build) dependency closure of the `miru` package ----
const meta = JSON.parse(
  execFileSync(
    "cargo",
    ["metadata", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-msvc", "--manifest-path", join(root, "src-tauri", "Cargo.toml")],
    { encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
  ),
);
const byId = new Map(meta.packages.map((p) => [p.id, p]));
const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
const rootId = meta.packages.find((p) => p.name === "miru").id;
const seen = new Set();
const stack = [rootId];
while (stack.length > 0) {
  const id = stack.pop();
  if (seen.has(id)) continue;
  seen.add(id);
  nodes
    .get(id)
    .deps.filter((d) => d.dep_kinds.some((k) => k.kind === null))
    .forEach((d) => stack.push(d.pkg));
}
seen.delete(rootId);
const crates = [...seen]
  .map((id) => byId.get(id))
  .map((p) => ({
    name: p.name,
    version: p.version,
    license: p.license,
    repository: p.repository,
    texts: licenseTexts(dirname(p.manifest_path), p.license_file ?? undefined),
  }))
  .sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));

writeFileSync(
  join(root, "LICENSES", "THIRD_PARTY_RUST.txt"),
  render(
    "Miru - Rust crate notices",
    "Rust crates statically linked into miru.exe (normal dependency closure, Windows x64).\n" +
      "For crates offered under a choice of licenses, Miru uses them under any one of the listed options;\n" +
      "all license files shipped in each crate are reproduced below.",
    crates,
  ),
);

// ---- npm packages: production dependency closure + tailwindcss (its generated CSS is bundled) ----
const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8"));
const pkgJson = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
const npmSeen = new Set();
const npmStack = [...Object.keys(pkgJson.dependencies ?? {}), "tailwindcss"];
while (npmStack.length > 0) {
  const name = npmStack.pop();
  if (npmSeen.has(name)) continue;
  const entry = lock.packages[`node_modules/${name}`];
  if (!entry) throw new Error(`missing from package-lock.json: ${name}`);
  npmSeen.add(name);
  Object.keys(entry.dependencies ?? {}).forEach((d) => npmStack.push(d));
}
const npmPackages = [...npmSeen]
  .map((name) => {
    const dir = join(root, "node_modules", name);
    const pj = JSON.parse(readFileSync(join(dir, "package.json"), "utf8"));
    const repo = typeof pj.repository === "string" ? pj.repository : pj.repository?.url;
    return { name, version: pj.version, license: pj.license, repository: repo, texts: licenseTexts(dir) };
  })
  .sort((a, b) => a.name.localeCompare(b.name));

writeFileSync(
  join(root, "LICENSES", "THIRD_PARTY_NPM.txt"),
  render("Miru - npm package notices", "npm packages bundled into the frontend (dist/assets).", npmPackages),
);

console.log(`rust crates: ${crates.length}, npm packages: ${npmPackages.length}`);
console.log(`rust crates without license file: ${crates.filter((c) => c.texts.length === 0).map((c) => c.name).join(", ") || "none"}`);
