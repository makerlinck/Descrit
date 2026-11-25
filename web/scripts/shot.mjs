// 开发用截图：打开页面，可选地执行一段脚本或按键，然后截图。
// 用法：CHROME=… node scripts/shot.mjs <url> <out.png> [js 表达式（在页面中执行）] [等待毫秒]
import { writeFileSync } from "node:fs";
import { launch, sleep } from "./cdp.mjs";

const [url, out, expr, wait] = process.argv.slice(2);
if (!url || !out) {
  console.error("usage: node scripts/shot.mjs <url> <out.png> [expr] [waitMs]");
  process.exit(2);
}
const page = await launch({ width: 1440, height: 900 });
try {
  await page.send("Emulation.setEmulatedMedia", {
    features: [{ name: "prefers-color-scheme", value: "dark" }],
  });
  await page.send("Page.navigate", { url });
  await sleep(2500);
  if (expr) {
    const r = await page.evaluate(expr);
    if (r !== undefined) console.log(JSON.stringify(r));
  }
  await sleep(Number(wait ?? 800));
  const { data } = await page.send("Page.captureScreenshot", { format: "png" });
  writeFileSync(out, Buffer.from(data, "base64"));
} finally {
  await page.close();
}
