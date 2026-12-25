// SPDX-License-Identifier: MIT
import { existsSync } from "node:fs";
import { readFile, readdir, writeFile } from "node:fs/promises";
import { dirname, join, resolve } from "node:path";
const root = resolve(import.meta.dir, ".."),
  seen = new Set<string>();
const sections: string[] = [];
async function visit(name: string, from: string) {
  let cursor = from,
    folder = "";
  for (;;) {
    const candidate = join(cursor, "node_modules", name);
    if (existsSync(join(candidate, "package.json"))) {
      folder = candidate;
      break;
    }
    const parent = dirname(cursor);
    if (parent === cursor) throw Error("Missing dependency " + name);
    cursor = parent;
  }
  const pkg = JSON.parse(await readFile(join(folder, "package.json"), "utf8"));
  const key = pkg.name + "@" + pkg.version;
  if (seen.has(key)) return;
  seen.add(key);
  const files = (await readdir(folder))
    .filter((n) => /^(licen[sc]e|copying|notice|copyright)/i.test(n))
    .sort();
  if (!files.length && pkg.license !== "MIT")
    throw Error("Missing license text for " + key);
  const text = await Promise.all(
    files.map(
      async (file) =>
        "--- " + file + " ---\n" + (await readFile(join(folder, file), "utf8")),
    ),
  );
  if (!files.length) {
    const standard = await readFile(
      join(root, "node_modules/steam-user/LICENSE"),
      "utf8",
    );
    text.push(
      "Upstream package declares MIT but omits a standalone license file. Author: " +
        JSON.stringify(
          pkg.author || pkg.contributors || "See source repository",
        ) +
        "\nPackage declaration: " +
        JSON.stringify({
          name: pkg.name,
          version: pkg.version,
          license: pkg.license,
          author: pkg.author,
          repository: pkg.repository,
        }) +
        "\n\nStandard MIT terms (copyright attribution above):\n" +
        standard.slice(standard.indexOf("Permission is hereby granted")),
    );
  }
  sections.push(
    key +
      "\nLicense: " +
      (pkg.license || "See accompanying license text") +
      "\nSource: " +
      (typeof pkg.repository === "string"
        ? pkg.repository
        : pkg.repository?.url || pkg.homepage || "npm:" + pkg.name) +
      "\n" +
      text.join("\n"),
  );
  for (const dep of Object.keys(pkg.dependencies || {}).sort())
    await visit(dep, folder);
}
const pkg = JSON.parse(await readFile(join(root, "package.json"), "utf8"));
for (const dep of Object.keys(pkg.dependencies).sort()) await visit(dep, root);
await writeFile(
  join(root, "THIRD_PARTY_NOTICES.txt"),
  "MyGS Steam helper runtime JavaScript dependency notices\n\nGenerated from pinned Bun dependencies. Bun runtime notices are distributed separately with the host runtime packaging.\n\n" +
    sections
      .sort()
      .join("\n\n" + "=".repeat(72) + "\n\n")
      .replace(/\r\n/g, "\n")
      .replace(/[ \t]+$/gm, ""),
);
process.stdout.write(
  `Recorded ${sections.length} runtime dependency licenses\n`,
);
