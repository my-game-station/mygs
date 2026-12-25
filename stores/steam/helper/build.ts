// SPDX-License-Identifier: MIT
import { readFile } from "node:fs/promises";
import { dirname, join } from "node:path";
const here = import.meta.dir;
const dirRead = /require\((['"])fs\1\)\.readFileSync\(__dirname \+ (['"])\/([\w.-]+)\2\)/g;
// A bundled dependency that reads a file beside itself at runtime would bake this
// checkout's path into the binary. Embed such files; refuse any other location use.
export async function embedDirReads(source: string, directory: string) {
  let embedded = source;
  for (const [match, , , name] of source.matchAll(dirRead)) {
    const bytes = await readFile(join(directory, name));
    embedded = embedded.replace(
      match,
      `Buffer.from(${JSON.stringify(bytes.toString("base64"))}, "base64")`,
    );
  }
  if (/\b__(dirname|filename)\b/.test(embedded)) return null;
  return embedded;
}
if (import.meta.main) {
  // Upstream deliberately chooses optional native LZMA via a dynamic require. A
  // compiled helper decodes with the maintained pure JS MIT decoder on a pool of
  // worker threads (src/lzma-pool.ts); the worker is a second entrypoint so the
  // binary embeds it. This only changes module resolution; no upstream source is copied.
  const result = await Bun.build({
    entrypoints: [process.argv[3] || join(here, "src/main.ts"), join(here, "src/lzma-worker.ts")],
    compile: { outfile: process.argv[2] || join(here, "dist/mygs-steam-helper") },
    // The worker lands at the bundle root, where lzma-pool's URL finds it.
    root: join(here, "src"),
    target: "bun",
    plugins: [
      {
        name: "steam-lzma-static",
        setup(build) {
          build.onLoad(
            { filter: /steam-user\/components\/cdn_compression\.js$/ },
            async (args) => {
              const source = await readFile(args.path, "utf8");
              const expected = "requireWithFallback('lzma-native', 'lzma')";
              if (!source.includes(expected))
                throw Error("steam-user LZMA import changed; review packaging");
              return {
                contents: source.replace(
                  expected,
                  `require(${JSON.stringify(join(here, "src/lzma-pool.ts"))})`,
                ),
                loader: "js",
                resolveDir: dirname(args.path),
              };
            },
          );
          build.onLoad(
            { filter: /node_modules\/.*\.[cm]?js$/ },
            async (args) => {
              const source = await readFile(args.path, "utf8");
              if (!/\b__(dirname|filename)\b/.test(source)) return undefined;
              const contents = await embedDirReads(source, dirname(args.path));
              if (contents === null)
                throw Error(`${args.path} uses its install location at runtime; review packaging`);
              return { contents, loader: "js", resolveDir: dirname(args.path) };
            },
          );
        },
      },
    ],
  });
  if (!result.success) {
    for (const log of result.logs) process.stderr.write(String(log) + "\n");
    process.exit(1);
  }
}
