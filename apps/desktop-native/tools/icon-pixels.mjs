// Generate 1x optical sizes from the shipped SVGs. No app, fixture, screenshot
// or host input. Native rendering still uses the vectors on scaled displays.
// Run from the repository root through the build slot and smoke lock. With an argument
// (`source/`) only the pictures whose key starts with it are drawn again; the rest stay.
import { readFile, writeFile } from "node:fs/promises";
const { chromium } = await import(
  process.env.PLAYWRIGHT_MODULE ||
    "/home/player/.local/lib/node_modules/@playwright/cli/node_modules/playwright/index.mjs"
);
const native = "apps/desktop-native/assets";
const web = "apps/desktop-native/assets";
const browser = await chromium.launch({
  executablePath: process.env.CHROME_EXECUTABLE || "/usr/bin/google-chrome-stable",
  headless: true,
});
const only = process.argv[2] || "";
const assets = {};
if (only) {
  const kept = JSON.parse(await readFile(`${native}/icons/optical.json`, "utf8"));
  for (const [key, data] of Object.entries(kept)) if (!key.startsWith(only)) assets[key] = data;
}
try {
  const page = await browser.newPage();
  async function draw(key, path, width, height = width, stroke = 2, margin = 0) {
    if (!key.startsWith(only)) return;
    const source = (await readFile(path, "utf8"))
      .replace(/<svg\b([^>]*)>/, (tag,attrs) => {
        // The controller glyphs have dimensions but no intrinsic viewBox.
        const w = attrs.match(/\bwidth="([\d.]+)"/)?.[1];
        const h = attrs.match(/\bheight="([\d.]+)"/)?.[1];
        return !attrs.includes("viewBox=") && w && h ?
          `<svg viewBox="0 0 ${w} ${h}"${attrs}>` : tag;
      })
      .replace(/(<svg\b[^>]*?)\swidth="[^"]*"/, "$1")
      .replace(/(<svg\b[^>]*?)\sheight="[^"]*"/, "$1")
      .replace(/<svg\s+/, `<svg width="${width}" height="${height}" `)
      .replace('stroke-width="2"', `stroke-width="${stroke}"`);
    assets[key] = await page.evaluate(async ({source, width, height, margin, edge}) => {
      const icon = new Image();
      icon.src = "data:image/svg+xml;charset=utf-8," + encodeURIComponent(source);
      await icon.decode();
      const canvas = document.createElement("canvas");
      const w = canvas.width = width + 2 * margin;
      const h = canvas.height = height + 2 * margin;
      const context = canvas.getContext("2d");
      if (margin) {
        context.shadowColor = "#000a";
        context.shadowOffsetY = 1;
        context.shadowBlur = 4;
      }
      if (edge) {
        // The plain controller is lines alone: a thin dark edge keeps it readable on a white cover.
        const dark = new Image();
        dark.src = icon.src.replaceAll(encodeURIComponent("#fff"), encodeURIComponent("#000"));
        await dark.decode();
        context.save();
        context.shadowColor = "transparent";
        context.globalAlpha = 0.4;
        for (const [x, y] of [[-0.75, 0], [0.75, 0], [0, -0.75], [0, 1]])
          context.drawImage(dark, margin + x, margin + y, width, height);
        context.restore();
      }
      context.drawImage(icon, margin, margin, width, height);
      // Preserve the SVG widget's tinting, clipping, opacity and RTL support.
      return `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="${w}" height="${h}"><image width="${w}" height="${h}" xlink:href="${canvas.toDataURL()}"/></svg>`;
    }, {source, width, height, margin, edge: key.startsWith("source/other/")});
  }
  for (const name of ["settings","library","heart","download","monitor"])
    await draw("tab/"+name, `${native}/icons/${name}.svg`, 19, 19, 1.7);
  for (const name of ["palette","monitor","wrench","download","radio","gamepad-2","server","package","library","user-round","info"])
    await draw("rail/"+name, `${native}/icons/${name}.svg`, 19);
  for (const [name, size] of Object.entries({
    bell:16, "refresh-cw":15, "maximize-2":15, "minimize-2":15,
    power:15, minus:16, copy:14, square:14, x:17,
  })) await draw("window/"+name, `${native}/icons/${name}.svg`, size);
  for (const family of ["xbox","playstation"])
    for (const role of ["confirm","back","search","more","prevTab","nextTab"]) {
      await draw(`prompt/${family}/${role}`, `${web}/input-prompts/${family}-${role}.svg`, 30);
    }
  await draw("wordmark", `${web}/brand/logo.svg`, 70, 28);
  for (const name of ["steam","epicgames","gog","amazon","kytyps5","astroport","other","mygs"])
    for (const size of [24,28])
      await draw(`source/${name}/${size}`, name==="mygs" ? `${web}/brand/icon.svg` :
        name==="other" ? `${web}/sources/other.svg` : `assets/brand/stores/${name}-color.svg`, size, size, 2, 6);
  // Without colour, for games that are not installed (decision 0276).
  for (const [name, style] of Object.entries({
    steam:"flat", gog:"flat", kytyps5:"flat", astroport:"flat", epicgames:"grey", amazon:"grey",
  }))
    for (const size of [24,28])
      await draw(`source/${name}-plain/${size}`, `assets/brand/stores/${name}-${style}.svg`, size, size, 2, 6);
  await writeFile(`${native}/icons/optical.json`, JSON.stringify(assets, null, 2)+"\n");
} finally {
  await browser.close();
}
