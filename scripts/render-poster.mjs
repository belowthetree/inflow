// 重新渲染 docs/assets 下的中英文宣传海报：1920×1080 画布，1.5× 输出为 2880×1620 JPEG。
// 依赖 desktop/e2e 的 playwright-core 与本机 Chrome / Edge。用法：node scripts/render-poster.mjs
import { chromium } from "../desktop/e2e/node_modules/playwright-core/index.mjs";
import { fileURLToPath, pathToFileURL } from "node:url";
import path from "node:path";

const assets = fileURLToPath(new URL("../docs/assets/", import.meta.url));
const browser = await chromium
  .launch({ channel: "chrome" })
  .catch(() => chromium.launch({ channel: "msedge" }));
const page = await browser.newPage({
  viewport: { width: 1920, height: 1080 },
  deviceScaleFactor: 1.5,
});
for (const lang of ["zh", "en"]) {
  await page.goto(pathToFileURL(path.join(assets, `poster-${lang}.html`)).href);
  await page.evaluate(() => document.fonts.ready);
  await page.screenshot({
    path: path.join(assets, `poster-${lang}.jpg`),
    type: "jpeg",
    quality: 92,
    clip: { x: 0, y: 0, width: 1920, height: 1080 },
  });
}
await browser.close();
