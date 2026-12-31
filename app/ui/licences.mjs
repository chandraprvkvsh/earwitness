// Lists the licences of every installed npm package and fails on one that is not allowed. No package needed.
import { readFileSync } from "node:fs";

const ALLOWED = new Set(["MIT", "MIT-0", "Apache-2.0", "BSD-2-Clause", "BSD-3-Clause", "ISC", "0BSD", "Zlib", "Unlicense", "MPL-2.0", "BlueOak-1.0.0", "Unicode-3.0"]);
// Data used while building only; nothing of it is in the app.
const BUILD_ONLY = new Map([["CC-BY-4.0", ["caniuse-lite"]], ["CC0-1.0", ["mdn-data"]], ["Python-2.0", ["argparse"]]]);

const lock = JSON.parse(readFileSync(new URL("package-lock.json", import.meta.url), "utf8"));
const count = new Map();
const bad = [];
for (const [path, p] of Object.entries(lock.packages)) {
  if (!path) continue;
  const name = path.replace(/^.*node_modules\//, "");
  const licence = p.license ?? "unknown";
  count.set(licence, (count.get(licence) ?? 0) + 1);
  const fine = licence.replace(/[()]/g, "").split(" OR ").some((l) => l.split(" AND ").every((one) => ALLOWED.has(one)));
  if (!fine && !(p.dev && BUILD_ONLY.get(licence)?.includes(name))) bad.push(`${name}: ${licence}`);
}
const shipped = Object.entries(lock.packages).filter(([path, p]) => path && !p.dev);
for (const [path, p] of shipped) console.log(`in the app: ${path.replace(/^.*node_modules\//, "")} ${p.version} ${p.license}`);
for (const [licence, n] of [...count].sort((a, b) => b[1] - a[1])) console.log(`${n}\t${licence}`);
if (bad.length) {
  console.error(`Not allowed:\n${bad.join("\n")}`);
  process.exit(1);
}
