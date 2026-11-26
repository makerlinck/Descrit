// 走查（M1 F6、M2a F9、M2b F7、M3 F6）：在真实浏览器中对 mock 构建走完导入、浏览、集合、回收站、任务队列，
// 以及运行标注、标注模式逐张审核、按词条与状态筛选、修订历史回退、设置中的模型与审核偏好；
// M2b：发起抽检与审核抽中项、决定、问题队列、参考词库导入与映射、补全范围、等价与统一、弃用、实体、拖放。
// M3：从当前筛选新建数据集、用预设新建目标并绑定、漏斗跳转、预览与编辑器中的未保存配置、构建与产物 diff、
// 修补、对比与过期修补（问题队列 → 沿用修补）、导出到服务器目录与下载 zip。
// 用真实的鼠标与键盘事件（Input.dispatch*），上传用 DOM.setFileInputFiles 选择真实文件，
// 因此会经过浏览器的 XHR 与 MSW 的 Service Worker。每一步记录结果并截图。
//
// 用法（在 web/ 下）：
//   npx vite build --mode mock && npx vite preview --mode mock --port 4173 &
//   CHROME=/path/to/chromium OUT=/tmp/walkthrough node scripts/walkthrough-mock.mjs
//   （BASE 指定预览地址；ONLY=M3 只跑名称以 M3 开头的步骤）
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { crc32, deflateSync } from "node:zlib";
import { launch, sleep } from "./cdp.mjs";

const base = process.env.BASE ?? "http://localhost:4173";
const out = process.env.OUT ?? mkdtempSync(join(tmpdir(), "descrit-walkthrough-"));
mkdirSync(out, { recursive: true });
const J = JSON.stringify;

// ---------- 测试文件 ----------

function png(w, h, [r, g, b]) {
  const raw = Buffer.alloc((w * 3 + 1) * h);
  for (let y = 0; y < h; y++) {
    const row = y * (w * 3 + 1);
    for (let x = 0; x < w; x++) {
      raw[row + 1 + x * 3] = (r + x) & 255;
      raw[row + 2 + x * 3] = (g + y) & 255;
      raw[row + 3 + x * 3] = b;
    }
  }
  const chunk = (type, data) => {
    const len = Buffer.alloc(4);
    len.writeUInt32BE(data.length);
    const body = Buffer.concat([Buffer.from(type), data]);
    const crc = Buffer.alloc(4);
    crc.writeUInt32BE(crc32(body));
    return Buffer.concat([len, body, crc]);
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const fixtures = mkdtempSync(join(tmpdir(), "descrit-fixtures-"));
const files = {
  "walk_red.png": png(320, 200, [200, 40, 40]),
  "walk_green.png": png(200, 320, [40, 200, 40]),
  "walk_blue.png": png(256, 256, [40, 40, 200]),
  "walk_red_copy.png": png(320, 200, [200, 40, 40]),
  "walk_notes.txt": Buffer.from("not an image\n"),
};
for (const [name, data] of Object.entries(files)) writeFileSync(join(fixtures, name), data);
// M2b：导入参考词库用的 CSV（名称、booru 数字分类、次数；没有表头）
const walkCsv = join(fixtures, "walk_tags.csv");
writeFileSync(walkCsv, "walk_bokeh,0,120\nwalk_series,3,40\nwalk_hero,4,12\n");

// ---------- 页面内的查找工具 ----------

const helper = `(() => {
  const SEL = {
    button: "button,[role=button]",
    menuitem: "[role=menuitem],[role=menuitemradio]",
    option: "[role=option]",
    dialog: "[role=dialog]",
    textbox: "input:not([type=checkbox]):not([type=file]):not([type=range]),textarea",
    listbox: "[role=listbox]",
    region: "section[aria-label],[role=region]",
    toolbar: "[role=toolbar]",
    status: "[role=status]",
    combobox: "select",
    row: "tr",
  };
  const nameOf = (el) => {
    const label = el.getAttribute("aria-label");
    if (label) return label.trim();
    const by = el.getAttribute("aria-labelledby");
    if (by) return (document.getElementById(by)?.textContent ?? "").trim();
    return (el.textContent ?? "").trim();
  };
  const visible = (el) => {
    const r = el.getBoundingClientRect();
    return r.width > 0 && r.height > 0;
  };
  const match = (el, name) =>
    name == null ? true : name.startsWith("~") ? nameOf(el).includes(name.slice(1)) : nameOf(el) === name;
  const all = (role, name, within) => {
    let root = document;
    if (within) {
      root = all(within[0], within[1], within[2])[0];
      if (!root) return [];
    }
    return [...root.querySelectorAll(SEL[role] ?? role)].filter((el) => visible(el) && match(el, name));
  };
  const grid = () => document.querySelector('[role=listbox][aria-label="资源网格"]');
  const cards = () => [...(grid()?.querySelectorAll("[role=option]") ?? [])];
  const total = () => {
    const t = [...document.querySelectorAll("[aria-live=polite]")]
      .map((e) => e.textContent ?? "")
      .find((s) => /^[\\d,]+ 项$/.test(s));
    return t === undefined ? null : Number(t.replace(/[^\\d]/g, ""));
  };
  const sidebarCount = (name) => {
    const b = [...document.querySelectorAll("aside button")].find((el) => {
      const n = el.querySelector("span:not([class*=dot])");
      return el.textContent.startsWith(name) && /^[\\d,]*$/.test(el.textContent.slice(name.length));
    });
    return b ? Number(b.textContent.slice(name.length).replace(/[^\\d]/g, "") || "0") : null;
  };
  const toasts = () => all("status").map((e) => e.textContent ?? "");
  // 侧栏的行按钮（名称 + 计数）；有子集合时折叠按钮的 aria-label 也是名称，因此不按名称匹配
  const sidebarButton = (name) =>
    [...document.querySelectorAll("aside button:not([aria-label])")].find(
      (el) => el.textContent.startsWith(name) && /^[\\d,]*$/.test(el.textContent.slice(name.length)),
    ) ?? null;
  window.__w = { all, nameOf, grid, cards, total, sidebarCount, toasts, sidebarButton };
})();`;

// ---------- 驱动 ----------

const page = await launch({ width: 1600, height: 1000 });
const { send, evaluate } = page;
await send("Page.addScriptToEvaluateOnNewDocument", { source: helper });
await send("Emulation.setEmulatedMedia", {
  features: [{ name: "prefers-color-scheme", value: "dark" }],
});

const results = [];
let shotIndex = 0;

async function shot(name) {
  shotIndex += 1;
  const file = join(out, `${String(shotIndex).padStart(2, "0")}-${name}.png`);
  const { data } = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(file, Buffer.from(data, "base64"));
  return file;
}

async function waitFor(expr, label, timeout = 10000) {
  const t0 = Date.now();
  let last;
  while (Date.now() - t0 < timeout) {
    try {
      last = await evaluate(expr);
      if (last) return last;
    } catch (e) {
      last = String(e);
    }
    await sleep(80);
  }
  throw new Error(`timeout: ${label ?? expr} (last: ${J(last)})`);
}

async function locate(role, name, within, timeout = 8000) {
  return waitFor(
    `(() => { const el = __w.all(${J(role)}, ${J(name)}, ${J(within ?? null)})[0];
      if (!el) return null; el.scrollIntoView({ block: "nearest" });
      const r = el.getBoundingClientRect(); return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`,
    `${role} ${name ?? ""}${within ? ` in ${within.join(" ")}` : ""}`,
    timeout,
  );
}

async function mouse({ x, y }, { modifiers = 0, clickCount = 1 } = {}) {
  await send("Input.dispatchMouseEvent", { type: "mouseMoved", x, y, modifiers });
  for (let c = 1; c <= clickCount; c++) {
    const ev = { x, y, modifiers, button: "left", buttons: 1, clickCount: c };
    await send("Input.dispatchMouseEvent", { ...ev, type: "mousePressed" });
    await send("Input.dispatchMouseEvent", { ...ev, type: "mouseReleased", buttons: 0 });
  }
}

/** 把元素滚到视口中间，确认该点命中的就是它，再用真实的鼠标事件点击 */
async function clickExact(expr, label) {
  const p = await waitFor(
    `(() => { const el = ${expr}; if (!el || el.disabled) return null;
      el.scrollIntoView({ block: "center" }); const r = el.getBoundingClientRect();
      const x = r.left + r.width / 2, y = r.top + r.height / 2;
      const hit = document.elementFromPoint(x, y);
      return el.contains(hit) ? { x, y } : null; })()`,
    `clickable ${label}`,
  );
  await mouse(p);
}

async function click(role, name, opts = {}) {
  await mouse(await locate(role, name, opts.within), opts);
}

async function clickSidebar(name, opts = {}) {
  const p = await waitFor(
    `(() => { const el = __w.sidebarButton(${J(name)}); if (!el) return null;
      el.scrollIntoView({ block: "nearest" }); const r = el.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`,
    `sidebar ${name}`,
  );
  await mouse(p, opts);
}

async function clickCard(index, opts = {}) {
  const p = await waitFor(
    `(() => { const el = __w.grid()?.querySelector('[data-asset-index="${index}"]');
      if (!el) return null; const r = el.getBoundingClientRect();
      return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`,
    `card ${index}`,
  );
  await mouse(p, opts);
}

const KEYS = {
  Enter: { code: "Enter", vk: 13, text: "\r" },
  Escape: { code: "Escape", vk: 27 },
  " ": { code: "Space", vk: 32, text: " " },
  Delete: { code: "Delete", vk: 46 },
  ArrowRight: { code: "ArrowRight", vk: 39 },
  ArrowLeft: { code: "ArrowLeft", vk: 37 },
  ArrowDown: { code: "ArrowDown", vk: 40 },
  ArrowUp: { code: "ArrowUp", vk: 38 },
};
const CTRL = 2;
const SHIFT = 8;

async function key(k, modifiers = 0) {
  const spec = KEYS[k] ?? {
    code: `Key${k.toUpperCase()}`,
    vk: k.toUpperCase().charCodeAt(0),
    text: k,
  };
  const text = modifiers & CTRL ? undefined : spec.text;
  const ev = { key: k, code: spec.code, windowsVirtualKeyCode: spec.vk, modifiers };
  await send("Input.dispatchKeyEvent", { ...ev, type: text ? "keyDown" : "rawKeyDown", text });
  await send("Input.dispatchKeyEvent", { ...ev, type: "keyUp" });
}

async function type(text) {
  await send("Input.insertText", { text });
}

/** 逐键输入（ASCII），每个字符一次 keyDown / keyUp，与真实键盘一样逐次触发重新渲染 */
async function typeKeys(text) {
  for (const ch of text) {
    await send("Input.dispatchKeyEvent", {
      type: "keyDown",
      key: ch,
      text: ch,
      unmodifiedText: ch,
    });
    await send("Input.dispatchKeyEvent", { type: "keyUp", key: ch });
  }
}

async function selectAllText() {
  await key("a", CTRL);
}

const toastWith = (text) =>
  waitFor(`__w.toasts().some((t) => t.includes(${J(text)}))`, `toast ${text}`, 15000);

/** 只跑名称以此开头的步骤（调试用，例如 ONLY=M3；不设置时跑全部） */
const only = process.env.ONLY ?? "";

async function step(name, fn) {
  if (only && !name.startsWith(only)) return;
  const t0 = Date.now();
  try {
    const note = await fn();
    results.push({ step: name, ok: true, ms: Date.now() - t0, note: note ?? "" });
    console.log(`PASS  ${name}${note ? ` — ${note}` : ""}`);
  } catch (e) {
    const file = await shot(`FAIL-${name.replace(/[^\w一-龥]+/g, "_")}`).catch(() => "");
    results.push({
      step: name,
      ok: false,
      ms: Date.now() - t0,
      note: String(e.message ?? e),
      file,
    });
    console.log(`FAIL  ${name} — ${e.message ?? e}`);
  }
}

const go = async (path) => {
  await send("Page.navigate", { url: `${base}${path}` });
  await waitFor("document.readyState === 'complete' && !!window.__w", "load");
};

// ---------- 走查 ----------

const COLL = "走查集合";
const COLL2 = "走查集合·改名";
const CHILD = "走查子集合";

try {
  await go("/library?mock-assets=3000&mock-idle");

  await step("外壳与资源库加载", async () => {
    await waitFor("__w.cards().length > 20", "cards");
    await locate("button", "Descrit 菜单");
    await locate("textbox", "搜索资源");
    await locate("button", "任务队列");
    const total = await waitFor("__w.total()", "total");
    // 侧栏各行（快捷筛选、集合、回收站）都是 30px 高（design/ui-v1）
    const heights = await evaluate(
      `[...document.querySelectorAll("aside button:not([aria-label])")].map((b) => Math.round(b.getBoundingClientRect().height))`,
    );
    if (heights.length < 8 || heights.some((h) => h !== 30)) {
      throw new Error(`sidebar row heights ${heights.join(",")}`);
    }
    await shot("library-dark");
    return `${total} 项`;
  });

  // ----- 浏览 -----

  await step("单击、Shift 范围选、检查器", async () => {
    await clickCard(0);
    await waitFor(
      `__w.all("aside", "~哈希").length > 0 || document.body.textContent.includes("哈希")`,
      "inspector detail",
    );
    await clickCard(5, { modifiers: SHIFT });
    await waitFor(
      `__w.all("toolbar", "批量操作")[0]?.textContent.includes("已选 6 项")`,
      "6 selected",
    );
    await shot("selection-range");
    await key("Escape");
    await waitFor(`__w.all("toolbar", "批量操作").length === 0`, "cleared");
  });

  await step("全局搜索作用于 text 筛选", async () => {
    const before = await evaluate("__w.total()");
    await click("textbox", "搜索资源");
    await typeKeys("neon");
    await key("Enter");
    await waitFor(`__w.total() !== null && __w.total() < ${before}`, "filtered total");
    await waitFor(
      `__w.cards().length > 0 && __w.cards().every((c) => c.textContent.includes("neon"))`,
      "all cards neon",
    );
    const n = await evaluate("__w.total()");
    await shot("search-neon");
    return `${before} → ${n} 项`;
  });

  await step("保存当前筛选为智能集合（保存后进入该集合）", async () => {
    const n = await evaluate("__w.total()");
    await click("button", "保存当前筛选为智能集合");
    await locate("textbox", "集合名称");
    await selectAllText();
    await type("霓虹");
    await key("Enter");
    await waitFor(`__w.sidebarCount("霓虹") === ${n}`, "smart collection count");
    await waitFor(
      `__w.all("nav", "位置")[0]?.textContent.includes("霓虹") && __w.total() === ${n}`,
      "scope is smart collection",
    );
    return `霓虹 = ${n} 项`;
  });

  await step("排序：标题 A→Z", async () => {
    await click("button", "排序");
    await click("menuitem", "标题 A→Z");
    await waitFor(
      `(() => { const t = __w.cards().slice(0, 12).map((c) => c.querySelector("[title]")?.getAttribute("title") ?? "");
        return t.length > 3 && t.every((x, i) => i === 0 || t[i - 1].localeCompare(x) <= 0); })()`,
      "sorted titles",
    );
  });

  await step("回到全部资源（筛选清空）", async () => {
    await clickSidebar("全部资源");
    await waitFor(
      `__w.total() > 2000 && !__w.all("nav", "位置")[0]?.textContent.includes("霓虹")`,
      "unfiltered",
    );
  });

  await step("空格快速预览与 Esc", async () => {
    await clickCard(2);
    await key(" ");
    await locate("dialog", "快速预览");
    await shot("quick-preview");
    await key("Escape");
    await waitFor(`__w.all("dialog", "快速预览").length === 0`, "preview closed");
  });

  await step("单图视图：Enter 打开、J/K 切换、Esc 返回并保留选择与滚动", async () => {
    const grid = "__w.grid()";
    await evaluate(`${grid}.scrollTop = 600`);
    await sleep(300);
    const scrolled = await evaluate(`${grid}.scrollTop`);
    const idx = await evaluate(`(() => { const top = __w.grid().getBoundingClientRect().top;
      return Number(__w.cards().filter((c) => c.getBoundingClientRect().top > top + 8)[8].dataset.assetIndex); })()`);
    await clickCard(idx);
    const id = await evaluate(
      `__w.grid().querySelector('[data-asset-index="${idx}"]').dataset.assetId`,
    );
    await key("Enter");
    await waitFor(`location.search.includes("asset=${id}")`, "viewer url");
    await locate("listbox", "胶片条");
    await shot("viewer");
    const label = `document.querySelector('[role=dialog][tabindex="-1"]')?.getAttribute("aria-label")`;
    const before = await evaluate(label);
    await key("j");
    await waitFor(`!location.search.includes("asset=${id}")`, "J next");
    // 等单图视图换到下一张（标题更新）之后再按 K
    await waitFor(`${label} !== ${J(before)}`, "viewer updated");
    await key("k");
    await waitFor(`location.search.includes("asset=${id}")`, "K back");
    await key("Escape");
    await waitFor(`!location.search.includes("asset=")`, "closed");
    await waitFor(
      `__w.grid().querySelector('[data-asset-id="${id}"]')?.getAttribute("aria-selected") === "true"`,
      "selection kept",
    );
    const after = await evaluate(`${grid}.scrollTop`);
    if (Math.abs(after - scrolled) > 2) throw new Error(`scrollTop ${scrolled} → ${after}`);
    await key("Escape");
    return `scrollTop ${after}`;
  });

  await step("缩略图尺寸滑块", async () => {
    const before = await evaluate(`__w.cards()[0].getBoundingClientRect().width`);
    await evaluate(`(() => { const r = document.querySelector('input[type=range]');
      const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
      set.call(r, String(Number(r.max))); r.dispatchEvent(new Event("input", { bubbles: true })); })()`);
    await waitFor(`__w.cards()[0].getBoundingClientRect().width > ${before}`, "bigger thumbs");
    const after = await evaluate(`__w.cards()[0].getBoundingClientRect().width`);
    await evaluate(`(() => { const r = document.querySelector('input[type=range]');
      const set = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set;
      set.call(r, "136"); r.dispatchEvent(new Event("input", { bubbles: true })); })()`);
    return `${before} → ${after} px`;
  });

  // ----- 集合 -----

  await step("新建手动集合", async () => {
    await click("button", "新建集合");
    await locate("textbox", "集合名称");
    await selectAllText();
    await type(COLL);
    await key("Enter");
    await waitFor(`__w.sidebarCount(${J(COLL)}) === 0`, "collection created");
  });

  await step("双击重命名", async () => {
    await clickSidebar(COLL, { clickCount: 2 });
    await locate("textbox", "集合名称");
    await selectAllText();
    await type(COLL2);
    await key("Enter");
    await waitFor(`__w.sidebarCount(${J(COLL2)}) === 0`, "renamed");
  });

  await step("新建子集合、移到根级、拖回父集合（嵌套移动）", async () => {
    // 行菜单按钮在名称所在行内
    await evaluate(`(() => { const b = [...document.querySelectorAll("aside button")].find((el) => el.textContent.startsWith(${J(COLL2)}));
      b.parentElement.querySelector('[aria-label="集合操作"]').click(); })()`);
    await click("menuitem", "新建子集合");
    await locate("textbox", "集合名称");
    await selectAllText();
    await type(CHILD);
    await key("Enter");
    await waitFor(`__w.sidebarCount(${J(CHILD)}) === 0`, "child created");
    const depth = (name) =>
      `parseFloat([...document.querySelectorAll("aside button")].find((el) => el.textContent.startsWith(${J(name)})).parentElement.style.paddingLeft)`;
    const d0 = await evaluate(depth(COLL2));
    const d1 = await evaluate(depth(CHILD));
    if (!(d1 > d0)) throw new Error(`child not nested (${d0}, ${d1})`);
    await evaluate(`(() => { const b = [...document.querySelectorAll("aside button")].find((el) => el.textContent.startsWith(${J(CHILD)}));
      b.parentElement.querySelector('[aria-label="集合操作"]').click(); })()`);
    await click("menuitem", "移到根级");
    await waitFor(`${depth(CHILD)} === ${d0}`, "moved to root");
    // HTML5 拖放：在页面内派发 dragstart / dragover / drop（处理函数是应用的真实代码）
    await evaluate(`(() => {
      const row = (n) => [...document.querySelectorAll("aside button")].find((el) => el.textContent.startsWith(n)).parentElement;
      const dt = new DataTransfer();
      const src = row(${J(CHILD)}), dst = row(${J(COLL2)});
      src.dispatchEvent(new DragEvent("dragstart", { bubbles: true, dataTransfer: dt }));
      dst.dispatchEvent(new DragEvent("dragover", { bubbles: true, cancelable: true, dataTransfer: dt }));
      dst.dispatchEvent(new DragEvent("drop", { bubbles: true, cancelable: true, dataTransfer: dt }));
      src.dispatchEvent(new DragEvent("dragend", { bubbles: true, dataTransfer: dt }));
    })()`);
    await waitFor(`${depth(CHILD)} > ${d0}`, "nested again");
    await shot("collections-tree");
    return `缩进 ${d0} → ${d1} px`;
  });

  await step("批量加入集合", async () => {
    await clickSidebar("全部资源");
    await waitFor("__w.cards().length > 20", "cards");
    await clickCard(0);
    await clickCard(4, { modifiers: SHIFT });
    await click("button", "~加入集合", { within: ["toolbar", "批量操作"] });
    await click("menuitem", `~${COLL2}`);
    await toastWith("已加入 5 项");
    await waitFor(`__w.sidebarCount(${J(COLL2)}) === 5`, "count 5");
  });

  await step("进入集合、移出当前集合", async () => {
    await clickSidebar(COLL2);
    await waitFor(`__w.cards().length === 5 && __w.total() === 5`, "5 in collection");
    await clickCard(0);
    await clickCard(1, { modifiers: CTRL });
    await click("button", "~移出当前集合");
    await toastWith("已移出 2 项");
    await waitFor(`__w.cards().length === 3 && __w.sidebarCount(${J(COLL2)}) === 3`, "3 left");
    await shot("collection-view");
  });

  await step("删除集合（确认对话框）", async () => {
    await evaluate(`(() => { const b = [...document.querySelectorAll("aside button")].find((el) => el.textContent.startsWith(${J(CHILD)}));
      b.parentElement.querySelector('[aria-label="集合操作"]').click(); })()`);
    await click("menuitem", "删除集合");
    await click("button", "删除", { within: ["dialog", "删除集合"] });
    await waitFor(`__w.sidebarCount(${J(CHILD)}) === null`, "deleted");
  });

  // ----- 回收站 -----

  let trashed0 = 0;
  await step("Delete 键移入回收站", async () => {
    await clickSidebar("全部资源");
    await waitFor("__w.cards().length > 20", "cards");
    trashed0 = await waitFor(`__w.sidebarCount("回收站")`, "trash count");
    await clickCard(0);
    await clickCard(2, { modifiers: SHIFT });
    await key("Delete");
    await toastWith("已移入回收站 3 项");
    await waitFor(`__w.sidebarCount("回收站") === ${trashed0 + 3}`, "trash +3");
    return `回收站 ${trashed0} → ${trashed0 + 3}`;
  });

  await step("回收站：恢复", async () => {
    await clickSidebar("回收站");
    await waitFor(`__w.total() === ${trashed0 + 3}`, "trash listed");
    await clickCard(0);
    await click("button", "~恢复", { within: ["toolbar", "批量操作"] });
    await toastWith("已恢复 1 项");
    await waitFor(`__w.total() === ${trashed0 + 2}`, "restored");
    await shot("trash");
  });

  await step("回收站：清空（确认对话框 → 任务）", async () => {
    await click("button", "清空回收站");
    await locate("dialog", "清空回收站");
    await click("button", "清空回收站", { within: ["dialog", "清空回收站"] });
    await toastWith("清空回收站");
    await waitFor(`__w.total() === 0 && __w.sidebarCount("回收站") === 0`, "trash empty", 20000);
  });

  // ----- 导入 -----

  let jobsBefore = 0;
  await step("导入面板：上传文件（分批、去重、不支持的格式）", async () => {
    await clickSidebar("全部资源");
    // 以 mock 的数量为准：从回收站切回时列表先显示缓存中较早的总数，随后才刷新
    jobsBefore = await evaluate("window.__descritMock.stats().active");
    await waitFor(`__w.total() === ${jobsBefore}`, "all assets total");
    await click("button", "Descrit 菜单");
    await click("menuitem", "~导入");
    await locate("dialog", "导入");
    const { result } = await send("Runtime.evaluate", {
      expression: `document.querySelector('[data-testid="import-files"]')`,
    });
    await send("DOM.setFileInputFiles", {
      objectId: result.objectId,
      files: Object.keys(files).map((n) => join(fixtures, n)),
    });
    await waitFor(`__w.all("dialog", "导入")[0]?.textContent.includes("5 个文件")`, "5 files");
    await shot("import-selected");
    await click("button", "开始导入", { within: ["dialog", "导入"] });
    await waitFor(
      `(() => { const d = __w.all("dialog", "导入")[0]; if (!d) return false;
        const v = (l) => [...d.querySelectorAll("dt")].find((x) => x.textContent === l)?.nextElementSibling?.textContent;
        return v("新增") === "3" && v("重复") === "1" && v("失败") === "1"; })()`,
      "import result 3/1/1",
      20000,
    );
    await waitFor(
      `__w.all("dialog", "导入")[0].textContent.includes("walk_notes.txt")`,
      "failed item listed",
    );
    await shot("import-result");
    await waitFor(`__w.total() === ${jobsBefore + 3}`, "library +3");
    return `资源 ${jobsBefore} → ${jobsBefore + 3}`;
  });

  await step("导入面板：服务器目录导入", async () => {
    await click("button", "继续导入", { within: ["dialog", "导入"] });
    await click("button", "服务器目录", { within: ["dialog", "导入"] });
    await click("textbox", null, { within: ["dialog", "导入"] });
    await typeKeys("rain_city/2026-12");
    await click("button", "开始导入", { within: ["dialog", "导入"] });
    await waitFor(
      `(() => { const d = __w.all("dialog", "导入")[0];
        const v = (l) => [...d.querySelectorAll("dt")].find((x) => x.textContent === l)?.nextElementSibling?.textContent;
        return v("新增") !== undefined && Number(v("新增")) > 0; })()`,
      "path import result",
      30000,
    );
    const text = await evaluate(
      `[...__w.all("dialog", "导入")[0].querySelectorAll("dl > div")].map((d) => d.textContent).join(" · ")`,
    );
    // 子路径逐键输入，任务的路径必须完整（对话框重新渲染时焦点不得跳走）
    await toastWith("/srv/descrit/import/rain_city/2026-12 完成");
    await key("Escape");
    return text;
  });

  // ----- 任务队列 -----

  await step("任务队列浮层：分组", async () => {
    await click("button", "任务队列");
    await locate("region", "已处理");
    const groups = await evaluate(
      `__w.all("region").filter((r) => ["处理中","已提交","失败","已处理"].includes(r.getAttribute("aria-label"))).map((r) => r.getAttribute("aria-label") + " " + r.querySelectorAll("li").length)`,
    );
    // 浮层完整位于视口内（宽度固定的浮层靠右对齐时不得超出）
    const box = await evaluate(`(() => { const p = __w.all("dialog", "任务队列")[0];
      for (const el of p.querySelectorAll("*")) el.scrollTop = 0;
      const r = p.getBoundingClientRect(); return { left: r.left, right: r.right, vw: innerWidth }; })()`);
    if (box.left < 0 || box.right > box.vw) throw new Error(`popover out of viewport ${J(box)}`);
    await shot("task-queue");
    return groups.join(" · ");
  });

  await step("任务队列：重试失败项", async () => {
    await click("button", "重试失败项", { within: ["region", "失败"] });
    await waitFor(
      `__w.all("region", "处理中").length + __w.all("region", "已提交").length > 0 ||
       __w.toasts().some((t) => t.includes("导入"))`,
      "retried job running",
      10000,
    );
  });

  await step("任务队列：取消运行中的任务", async () => {
    await key("Escape");
    await click("button", "Descrit 菜单");
    await click("menuitem", "~导入");
    // 面板保留上一次导入的结果，先开始新的导入
    await click("button", "继续导入", { within: ["dialog", "导入"] });
    await click("button", "服务器目录", { within: ["dialog", "导入"] });
    await click("textbox", null, { within: ["dialog", "导入"] });
    await selectAllText();
    await typeKeys("cancel_me/big_folder_for_cancel");
    await click("button", "开始导入", { within: ["dialog", "导入"] });
    await waitFor(
      `__w.all("dialog", "导入")[0]?.textContent.includes("处理中")`,
      "processing",
      10000,
    );
    await key("Escape");
    await click("button", "任务队列");
    await waitFor(
      `__w.all("region", "处理中")[0]?.textContent.includes("cancel_me/big_folder_for_cancel")`,
      "running",
      20000,
    );
    await click("button", "取消", { within: ["region", "处理中"] });
    await toastWith("已取消");
  });

  await step("任务队列：清除已处理", async () => {
    await locate("region", "已处理");
    await click("button", "~清除", { within: ["region", "已处理"] });
    await waitFor(`__w.all("region", "已处理").length === 0`, "processed cleared");
  });

  await step("任务队列：移除失败的任务；只剩不可重试的失败项时没有「重试失败项」", async () => {
    const row = (subject) =>
      `[...(__w.all("region", "失败")[0]?.querySelectorAll("li") ?? [])].find((li) => li.textContent.includes(${J(subject)}))`;
    // 上传任务唯一的失败项是不支持的格式：不可重试，但可以移除
    const uploadHasRetry = await evaluate(
      `!!${row("上传 · 5 个文件")}?.textContent.includes("重试")`,
    );
    if (uploadHasRetry) throw new Error("non-retryable job shows retry");
    const p = await waitFor(
      `(() => { const li = ${row("/srv/descrit/import/missing")}; if (!li) return null;
        const b = [...li.querySelectorAll("button")].find((x) => x.textContent.includes("移除"));
        if (!b) return null; b.scrollIntoView({ block: "nearest" }); const r = b.getBoundingClientRect();
        return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`,
      "remove button",
    );
    await mouse(p);
    await waitFor(`!${row("/srv/descrit/import/missing")}`, "failed job removed");
  });

  await step("实时更新：任务结束后列表总数与侧栏计数一致", async () => {
    await key("Escape");
    // 资源列表的失效有节流（至多每 2 秒一次），计数最终一致即可
    await waitFor(
      `__w.total() !== null && __w.total() === __w.sidebarCount("全部资源")`,
      "list total == stats",
      8000,
    );
    return `${await evaluate("__w.total()")} 项`;
  });

  await step("任务中心：完整列表与逐项状态", async () => {
    await click("button", "任务队列");
    await click("button", "~打开任务中心");
    await waitFor(`location.pathname === "/jobs"`, "jobs route");
    await waitFor(`document.querySelectorAll("tbody tr").length > 2`, "job rows");
    await click("button", "逐项状态");
    await waitFor(`document.querySelectorAll("tbody tr").length > 4`, "items expanded");
    await shot("jobs-center");
    return `${await evaluate(`document.querySelectorAll("tbody tr").length`)} 行`;
  });

  // ----- 标注（M2a） -----

  const draftCount = () => evaluate(`window.__descritMock.stats().by_review_state.draft`);
  const emptyCount = () => evaluate(`window.__descritMock.stats().by_review_state.empty`);
  const currentAsset = () => evaluate(`new URLSearchParams(location.search).get("asset")`);
  const baselineOf = (id) => evaluate(`window.__descritMock.getBaseline(${J(id)})`);
  // 单图视图的根元素（role=dialog、tabindex=-1，不是模态弹窗）
  const focusViewer = () =>
    evaluate(`document.querySelector('[role=dialog][tabindex="-1"]:not([aria-modal])')?.focus()`);
  const annotateReady = (id) =>
    waitFor(`!!document.querySelector('[data-annotate-asset="${id}"]')`, `annotate ${id}`);

  await step("运行标注：empty 中选 20 张 → 运行标注（默认设置）→ 全部变为 draft", async () => {
    await go("/library?mock-assets=3000&mock-idle");
    await waitFor("__w.cards().length > 20", "cards");
    await clickSidebar("empty");
    await waitFor(`location.search.includes("state=empty")`, "empty filter");
    await sleep(400);
    const before = { empty: await emptyCount(), draft: await draftCount() };
    await clickCard(0);
    await clickCard(19, { modifiers: SHIFT });
    await waitFor(`__w.all("toolbar", "批量操作")[0]?.textContent.includes("已选 20 项")`, "20");
    await click("button", "运行标注", { within: ["toolbar", "批量操作"] });
    await locate("dialog", "运行标注");
    await waitFor(`!!__w.all("dialog", "运行标注")[0]?.querySelector("select")`, "model select");
    await shot("annotate-dialog");
    await click("button", "运行", { within: ["dialog", "运行标注"] });
    await toastWith("标注 · 20 项");
    await waitFor(
      `window.__descritMock.stats().by_review_state.empty === ${before.empty - 20}`,
      "empty -20",
      20000,
    );
    await waitFor(`__w.total() === ${before.empty - 20}`, "list refreshed", 10000);
    const after = { empty: await emptyCount(), draft: await draftCount() };
    if (after.draft !== before.draft + 20)
      throw new Error(`draft ${before.draft} → ${after.draft}`);
    await toastWith("标注");
    return `empty ${before.empty} → ${after.empty} · draft ${before.draft} → ${after.draft}`;
  });

  await step(
    "标注模式：有待审提议 → 打开 → 3 切到标注；接受一条、拒绝一条，J 离开时确认",
    async () => {
      await clickSidebar("有待审提议");
      await waitFor(`location.search.includes("pending=1")`, "pending filter");
      await sleep(400);
      await clickCard(1);
      await key("Enter");
      await waitFor(`location.search.includes("asset=")`, "viewer");
      await locate("listbox", "胶片条");
      await key("3");
      const id = await currentAsset();
      await annotateReady(id);
      await shot("annotate-mode");
      const accept = await waitFor(
        `[...document.querySelectorAll('[data-annotate-asset] button[aria-label^="接受 "]')].map((b) => b.getAttribute("aria-label"))`,
        "accept buttons",
      );
      if (accept.length < 2) throw new Error(`entries ${accept.length}`);
      const acceptedTag = accept[0].slice(3);
      const rejectedTag = accept[1].slice(3);
      await click("button", accept[0]);
      await click("button", `拒绝 ${rejectedTag}`);
      await key("j");
      await locate("dialog", "未保存的修改");
      await shot("leave-dialog");
      await click("button", "确认", { within: ["dialog", "未保存的修改"] });
      await waitFor(`!location.search.includes("asset=${id}")`, "next");
      const b = await baselineOf(id);
      if (b.review_state !== "verified" || !b.content.tags.includes(acceptedTag)) {
        throw new Error(`baseline ${b.review_state} ${b.content.tags.join(",")}`);
      }
      if (b.content.tags.includes(rejectedTag)) throw new Error("rejected tag in content");
      return `r${b.revision} · +${acceptedTag} · ✕${rejectedTag}`;
    },
  );

  await step(
    "标注模式：编辑词条（自动补全）/ NL（EN 标记）/ 画框并关联词条 / 分级；Shift+Enter 存草稿不跳转",
    async () => {
      const id = await currentAsset();
      await annotateReady(id);
      await key("t");
      await typeKeys("very_lo");
      // 等到显示的是当前输入的建议（aria-busy 为 false）：之前按 Enter 只打开列表
      await waitFor(
        `(() => { const l = document.querySelector('[role=listbox][aria-label="添加词条"]');
          return l?.getAttribute("aria-busy") === "false" && l.querySelector('[role=option]')?.textContent.startsWith("very_long_hair"); })()`,
        "suggestion",
      );
      await key("Enter");
      await waitFor(
        `!!document.querySelector('[data-annotate-asset] button[aria-label^="very_long_hair · "]')`,
        "chip added",
      );
      await click("textbox", "NL");
      await key("a", CTRL);
      await typeKeys("A girl with very long hair stands in the rain at night.");
      await waitFor(
        `document.querySelector('[data-verdict]')?.dataset.verdict === "english"`,
        "EN ✓",
        5000,
      );
      // 画框：B，在图像中拖出一个框
      await key("Escape");
      await key("b");
      const img =
        await evaluate(`(() => { const r = document.querySelector('svg[role=application]').getBoundingClientRect();
      return { x: r.left, y: r.top, w: r.width, h: r.height }; })()`);
      const p0 = { x: img.x + img.w * 0.3, y: img.y + img.h * 0.3 };
      const p1 = { x: img.x + img.w * 0.6, y: img.y + img.h * 0.7 };
      const before = await evaluate(
        `document.querySelectorAll('svg[role=application] g[data-item]').length`,
      );
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...p0 });
      await send("Input.dispatchMouseEvent", {
        type: "mousePressed",
        ...p0,
        button: "left",
        buttons: 1,
        clickCount: 1,
      });
      for (let i = 1; i <= 8; i++) {
        await send("Input.dispatchMouseEvent", {
          type: "mouseMoved",
          x: p0.x + ((p1.x - p0.x) * i) / 8,
          y: p0.y + ((p1.y - p0.y) * i) / 8,
          button: "left",
          buttons: 1,
        });
      }
      await send("Input.dispatchMouseEvent", {
        type: "mouseReleased",
        ...p1,
        button: "left",
        buttons: 0,
        clickCount: 1,
      });
      await waitFor(
        `document.querySelectorAll('svg[role=application] g[data-item]').length === ${before + 1}`,
        "box drawn",
      );
      // 选中新条目后点击词条 chip：建立关联（Grounding）
      await waitFor(`document.body.textContent.includes("已选 it_")`, "grounding banner");
      await click("button", "~very_long_hair · ");
      await waitFor(
        `document.body.textContent.match(/已选 it_\\d+ object · 关联词条 1/)`,
        "linked 1",
      );
      // 分级：选一个与当前不同的（点当前的分级不改变内容），点中之后确认已按下
      const current = (await baselineOf(id)).content.rating;
      const want = ["sensitive", "questionable", "general"].find((r) => r !== current);
      const ratingButton = `[...document.querySelectorAll("fieldset button[aria-pressed]")].find((x) => x.textContent.startsWith(${J(want)}))`;
      await clickExact(ratingButton, `rating ${want}`);
      await waitFor(
        `${ratingButton}?.getAttribute("aria-pressed") === "true"`,
        `rating ${want} pressed`,
      );
      await shot("annotate-edited");
      await key("Escape");
      await focusViewer();
      await key("Enter", SHIFT);
      await waitFor(`window.__descritMock.getBaseline(${J(id)}).protected === true`, "saved draft");
      const b = await baselineOf(id);
      if ((await currentAsset()) !== id) throw new Error("navigated after save_draft");
      const item = b.content.items[b.content.items.length - 1];
      if (
        !b.content.tags.includes("very_long_hair") ||
        b.content.rating !== want ||
        !item?.terms.includes("very_long_hair")
      ) {
        throw new Error(JSON.stringify(b.content));
      }
      return `draft r${b.revision} · ${b.content.items.length} 条目 · nl ${b.nl_language}`;
    },
  );

  await step("Enter 确认后跳到下一张；关掉「确认后跳到下一张」后停在当前图", async () => {
    const id = await currentAsset();
    await key("Enter");
    await waitFor(`!location.search.includes("asset=${id}")`, "advanced");
    if ((await baselineOf(id)).review_state !== "verified") throw new Error("not verified");
    // 设置 · 审核：关掉
    await click("button", "Descrit 菜单");
    await click("menuitem", "设置");
    await click("button", "审核");
    await click("input[role=switch]", null);
    await waitFor(`localStorage.getItem("descrit.advanceAfterConfirm") === "false"`, "pref off");
    await shot("settings-review");
    await key("Escape");
    const here = await currentAsset();
    await annotateReady(here);
    await focusViewer();
    await key("Enter");
    await waitFor(
      `window.__descritMock.getBaseline(${J(here)}).review_state === "verified"`,
      "verified",
    );
    await sleep(300);
    if ((await currentAsset()) !== here) throw new Error("advanced with pref off");
    await evaluate(`localStorage.setItem("descrit.advanceAfterConfirm", "true")`);
    return "on → 下一张 · off → 停留";
  });

  await step("资源库按词条与状态筛选（URL 参数、计数）", async () => {
    await key("Escape");
    await waitFor(`!location.search.includes("asset=")`, "closed");
    await clickSidebar("全部资源");
    await sleep(300);
    const all = await waitFor("__w.total()", "total");
    await click("textbox", "词条筛选");
    await typeKeys("very_long_hair");
    await key("Enter");
    await waitFor(`location.search.includes("tag=very_long_hair")`, "tag param");
    await waitFor(`__w.total() !== null && __w.total() < ${all}`, "filtered");
    const withTag = await evaluate("__w.total()");
    await clickSidebar("verified");
    await waitFor(`location.search.includes("state=verified")`, "state param");
    await click("textbox", "词条筛选");
    await typeKeys("very_long_hair");
    await key("Enter");
    await waitFor(
      `location.search.includes("tag=very_long_hair") && location.search.includes("state=verified")`,
      "both",
    );
    await sleep(500);
    const both = await evaluate("__w.total()");
    const expected = await evaluate(
      `window.__descritMock.queryAssets({ filter: { status: "active", review_states: ["verified"], tags_include: ["very_long_hair"] }, limit: 1 }).total`,
    );
    if (both !== expected) throw new Error(`${both} ≠ ${expected}`);
    await shot("library-tag-filter");
    return `全部 ${all} → 含 very_long_hair ${withTag} → 且 verified ${both}`;
  });

  await step("修订历史：查看模式中展开修订、回退（确认对话框），修订号 +1", async () => {
    await clickCard(0);
    await key("Enter");
    await waitFor(`location.search.includes("asset=")`, "viewer");
    await locate("listbox", "胶片条");
    const id = await currentAsset();
    await key("1");
    await waitFor(`document.body.textContent.includes("修订历史")`, "view mode");
    const before = await baselineOf(id);
    if (before.revision < 2) throw new Error(`revision ${before.revision}`);
    // 右下角的轻提示可能盖住面板底部的按钮：等它们消失
    await waitFor(`__w.toasts().length === 0`, "no toasts", 10000);
    await clickExact(
      `[...document.querySelectorAll("button[aria-expanded]")].find((b) => (b.getAttribute("aria-label") ?? "").startsWith("r1 "))`,
      "r1",
    );
    await clickExact(
      `[...document.querySelectorAll("aside button")].find((b) => b.textContent === "回退到此修订")`,
      "revert",
    );
    await locate("dialog", "回退");
    await clickExact(
      `[...document.querySelectorAll("[aria-modal=true] button")].find((b) => b.textContent === "回退到此修订")`,
      "confirm",
    );
    await waitFor(
      `window.__descritMock.getBaseline(${J(id)}).revision === ${before.revision + 1}`,
      "reverted",
    );
    await waitFor(`document.body.textContent.includes("r${before.revision + 1}")`, "badge");
    await shot("revision-revert");
    const after = await baselineOf(id);
    return `r${before.revision} → r${after.revision}（${after.review_state}）`;
  });

  // ----- M2b：抽检、问题队列、词表、拖放 -----

  const mock = (expr) => evaluate(`(() => { const db = window.__descritMock; return ${expr}; })()`);
  const navTo = async (label, path) => {
    await click("a", `~${label}`);
    await waitFor(`location.pathname.startsWith(${J(path)})`, `route ${path}`);
  };
  /** 模态弹窗中第 n 个输入框获得焦点并全选（label 包住的输入框没有可访问名称可供定位） */
  const focusModalInput = (n) =>
    evaluate(`(() => { const el = document.querySelectorAll('[role=dialog][aria-modal=true] input:not([type=checkbox]):not([type=file])')[${n}];
      el?.focus(); el?.select?.(); return !!el; })()`);
  let batchId = "";

  await step("发起抽检：draft 中选 20 张 → 发起抽检（预览可入批与抽中数）→ 批次详情", async () => {
    await key("Escape");
    await click("a", "~资源库");
    await waitFor(`location.pathname.startsWith("/library")`, "library");
    await clickSidebar("draft");
    await waitFor(`location.search.includes("state=draft")`, "draft filter");
    await sleep(400);
    await clickCard(0);
    await clickCard(19, { modifiers: SHIFT });
    await waitFor(`__w.all("toolbar", "批量操作")[0]?.textContent.includes("已选 20 项")`, "20");
    await click("button", "发起抽检", { within: ["toolbar", "批量操作"] });
    await locate("dialog", "发起抽检");
    await focusModalInput(0);
    await typeKeys("walk batch");
    // 抽样率 0.1（抽中 2 张）；合格率阈值 0.5：一张通过、一张修正后通过时可以通过
    await focusModalInput(1);
    await typeKeys("0.1");
    await focusModalInput(2);
    await typeKeys("0.5");
    await waitFor(
      `document.querySelector("[data-batch-preview]")?.textContent.includes("可入批 20 · 抽中 2")`,
      "preview",
    );
    const preview = await evaluate(`document.querySelector("[data-batch-preview]").textContent`);
    await shot("batch-create");
    await click("button", "发起抽检", { within: ["dialog", "发起抽检"] });
    await waitFor(`/^\\/review\\/[0-9A-Z]{26}$/.test(location.pathname)`, "batch page");
    batchId = await evaluate(`location.pathname.split("/").pop()`);
    await waitFor(`document.body.textContent.includes("开始审核")`, "start button");
    await shot("batch-detail-open");
    return preview;
  });

  await step(
    "抽检审核：开始审核 → 通过（不修改）与修正后通过 → 决定通过 → 资源库中出现 sampled",
    async () => {
      await click("button", "开始审核");
      await waitFor(
        `location.search.includes("batch=") && location.search.includes("asset=")`,
        "viewer",
      );
      const first = await currentAsset();
      await annotateReady(first);
      await waitFor(
        `[...document.querySelectorAll("[data-annotate-asset] button")].some((b) => b.textContent.startsWith("通过"))`,
        "pass label",
      );
      await shot("batch-review-pass");
      await focusViewer();
      await key("Enter");
      await waitFor(
        `window.__descritMock.getBatch(${J(batchId)}).verdicts.pass === 1`,
        "verdict pass",
      );
      // 下一张抽中项：修改 NL 后「修正后通过」
      await focusViewer();
      await key("j");
      await waitFor(`new URLSearchParams(location.search).get("asset") !== ${J(first)}`, "next");
      const second = await currentAsset();
      await annotateReady(second);
      await click("textbox", "NL");
      await key("a", CTRL);
      await typeKeys("A walkthrough fix.");
      await waitFor(
        `[...document.querySelectorAll("[data-annotate-asset] button")].some((b) => b.textContent.startsWith("修正后通过"))`,
        "fixed label",
      );
      await shot("batch-review-fixed");
      await key("Enter", CTRL);
      await waitFor(
        `window.__descritMock.getBatch(${J(batchId)}).verdicts.fixed === 1`,
        "verdict fixed",
      );
      // 批次 chip → 批次详情 → 决定
      await clickExact(`document.querySelector('a[href="/review/${batchId}"]')`, "batch chip");
      await waitFor(`location.pathname === "/review/${batchId}"`, "batch page");
      await click("button", "决定 · 通过");
      await waitFor(`window.__descritMock.getBatch(${J(batchId)}).status === "passed"`, "passed");
      await waitFor(
        `window.__descritMock.getBatch(${J(batchId)}).promotion.promoted === 18`,
        "promoted",
        20000,
      );
      await waitFor(`document.body.textContent.includes("仍为 sampled")`, "summary");
      await shot("batch-detail-passed");
      const sampledTotal = await mock(`db.stats().by_review_state.sampled`);
      await click("a", "~资源库");
      await clickSidebar("sampled");
      await waitFor(`location.search.includes("state=sampled")`, "sampled filter");
      await waitFor(`__w.total() === ${sampledTotal}`, "sampled list");
      return `pass 1 · fixed 1 → 通过 · 升级 18 · sampled ${sampledTotal}`;
    },
  );

  await step("问题队列：打开、忽略、重新打开、标为已解决", async () => {
    // 一个失败的批次：开 batch_failed 问题
    await mock(`(() => {
      const ids = db.queryAssets({ filter: { status: "active", review_states: ["draft"] }, limit: 30 }).items.map((a) => a.asset_id);
      const b = db.createBatch({ title: "walk failed", selection: { kind: "ids", ids }, sample_rate: 0.1, pass_threshold: 0.99 });
      const m = db.batchMembers(b.batch_id, true, null, 10, null).items[0];
      const base = db.getBaseline(m.asset_id);
      db.commitBaseline(m.asset_id, { action: "verify", expected_revision: base.revision, content: { ...base.content, nl: "x" } });
      db.decideBatch(b.batch_id);
      return true;
    })()`);
    await navTo("问题", "/issues");
    await waitFor(`document.querySelectorAll('ul[aria-label="问题列表"] li').length > 0`, "issues");
    await shot("issues-open");
    await clickExact(
      `[...document.querySelectorAll("nav button")].find((b) => b.textContent.startsWith("待审提议"))`,
      "kind pending",
    );
    await waitFor(`location.search.includes("kind=pending_proposals")`, "kind param");
    await waitFor(
      `[...document.querySelectorAll('ul[aria-label="问题列表"] li')].every((li) => li.textContent.startsWith("待审提议"))`,
      "pending rows",
    );
    await clickExact(
      `document.querySelector('ul[aria-label="问题列表"] li input[type=checkbox]')`,
      "check",
    );
    await click("button", "忽略");
    await toastWith("已忽略 1 项");
    await click("button", "已忽略");
    await waitFor(
      `document.querySelectorAll('ul[aria-label="问题列表"] li').length === 1`,
      "dismissed",
    );
    await clickExact(
      `document.querySelector('ul[aria-label="问题列表"] li input[type=checkbox]')`,
      "check2",
    );
    await click("button", "重新打开");
    await toastWith("已重新打开 1 项");
    await click("button", "待处理");
    await clickExact(
      `[...document.querySelectorAll("nav button")].find((b) => b.textContent.startsWith("批次失败"))`,
      "kind failed",
    );
    await waitFor(
      `[...document.querySelectorAll('ul[aria-label="问题列表"] li')].some((li) => li.textContent.startsWith("批次失败"))`,
      "failed rows",
    );
    await clickExact(
      `[...document.querySelectorAll('ul[aria-label="问题列表"] li button')].find((b) => b.textContent === "标为已解决")`,
      "resolve",
    );
    await toastWith("已解决 1 项");
    // 「打开」：待审提议 → 单图视图的标注模式
    await clickExact(
      `[...document.querySelectorAll("nav button")].find((b) => b.textContent.startsWith("待审提议"))`,
      "kind pending 2",
    );
    await waitFor(
      `[...document.querySelectorAll('ul[aria-label="问题列表"] li')].every((li) => li.textContent.startsWith("待审提议"))`,
      "pending rows 2",
    );
    await clickExact(
      `[...document.querySelectorAll('ul[aria-label="问题列表"] li button')].find((b) => b.textContent === "打开")`,
      "open",
    );
    await waitFor(
      `location.pathname === "/library" && location.search.includes("issues=1")`,
      "viewer",
    );
    await waitFor(`!!document.querySelector("[data-annotate-asset]")`, "annotate");
    const stats = await mock(`db.issueStats()`);
    await key("Escape");
    return `open ${stats.open} · 忽略 / 重新打开 / 解决 / 打开`;
  });

  await step(
    "参考词库：导入 CSV 并映射分类、调整顺序；开启参考建议后补全出现参考词条且资源库在前",
    async () => {
      await navTo("词表", "/vocab");
      await click("button", "参考词库");
      await click("button", "导入…");
      await locate("dialog", "导入参考词库");
      const { result } = await send("Runtime.evaluate", {
        expression: `document.querySelector('[role=dialog][aria-modal=true] input[type=file]')`,
      });
      await send("DOM.setFileInputFiles", { objectId: result.objectId, files: [walkCsv] });
      await waitFor(
        `[...document.querySelectorAll('[role=dialog][aria-modal=true] input')].some((i) => i.value === "walk_tags")`,
        "name",
      );
      await click("button", "导入", { within: ["dialog", "导入参考词库"] });
      await waitFor(`!!document.querySelector('aside[aria-label="walk_tags"]')`, "detail");
      // 映射：来源分类 3 → meta，保存
      await evaluate(`(() => { const s = [...document.querySelectorAll("aside select")].find((x) => x.getAttribute("aria-label") === "映射到 3");
      s.value = "meta"; s.dispatchEvent(new Event("change", { bubbles: true })); })()`);
      await click("button", "保存映射");
      await waitFor(
        `[...window.__descritMock.terms.refs.vocabs.values()].find((v) => v.name === "walk_tags")?.map.get("3") === "meta"`,
        "mapping saved",
      );
      // 调整顺序：上移到第一
      for (let i = 0; i < 4; i++) {
        const p = await evaluate(
          `[...window.__descritMock.terms.refs.ordered()].findIndex((v) => v.name === "walk_tags")`,
        );
        if (p === 0) break;
        await click("button", "上移 walk_tags");
        await waitFor(
          `[...window.__descritMock.terms.refs.ordered()].findIndex((v) => v.name === "walk_tags") === ${p - 1}`,
          "moved",
        );
      }
      await shot("vocab-references");
      // 设置 · 审核：补全范围放宽
      await click("button", "Descrit 菜单");
      await click("menuitem", "设置");
      await click("button", "审核");
      await evaluate(`(() => { const s = document.getElementById("settings-completion");
      s.value = "references"; s.dispatchEvent(new Event("change", { bubbles: true })); })()`);
      await waitFor(`localStorage.getItem("descrit.completionScope") === "references"`, "scope");
      await key("Escape");
      await click("a", "~资源库");
      await click("textbox", "词条筛选");
      await typeKeys("walk_");
      await waitFor(
        `[...document.querySelectorAll('[role=listbox][aria-label="词条筛选"] [role=option]')].some((o) => o.textContent.includes("walk_tags"))`,
        "reference suggestion",
      );
      await shot("autocomplete-references");
      const texts = await evaluate(
        `[...document.querySelectorAll('[role=listbox][aria-label="词条筛选"] [role=option]')].map((o) => o.textContent)`,
      );
      await key("Escape");
      await key("Escape");
      return `${texts.length} 项建议，参考词条 ${texts.filter((x) => x.includes("walk_tags")).length}`;
    },
  );

  await step(
    "等价与统一：记录 rain ≡ night，按词条筛选包含等价词条；统一 school uniform",
    async () => {
      const before = await mock(
        `db.queryAssets({ filter: { status: "active", tags_include: ["rain"] }, limit: 1 }).total`,
      );
      await navTo("词表", "/vocab");
      await click("textbox", "包含");
      await typeKeys("rain");
      await clickExact(
        `[...document.querySelectorAll('ul[aria-label="词条列表"] li button')].find((b) => b.querySelector("[class*=name]")?.textContent === "rain")`,
        "rain row",
      );
      await waitFor(`!!document.querySelector('aside[aria-label="rain"]')`, "detail");
      await click("textbox", "添加等价…");
      await typeKeys("night");
      await clickExact(
        `[...document.querySelectorAll('[role=listbox][aria-label="添加等价…"] [role=option]')].find((o) => o.textContent.startsWith("night") && o.textContent.includes("资源库"))`,
        "night option",
      );
      await waitFor(
        `window.__descritMock.terms.groupIdOfTerm(window.__descritMock.terms.byNameRow("rain").id) !== undefined`,
        "group",
      );
      const after = await mock(
        `db.queryAssets({ filter: { status: "active", tags_include: ["rain"] }, limit: 1 }).total`,
      );
      await click("a", "~资源库");
      await click("textbox", "词条筛选");
      await typeKeys("rain");
      await key("Enter");
      await waitFor(`location.search.includes("tag=rain")`, "tag param");
      await waitFor(`__w.total() === ${after}`, "filtered with equivalents");
      // 统一：school_uniform 与 school uniform
      await navTo("词表", "/vocab");
      await click("textbox", "包含");
      await typeKeys("school");
      await clickExact(
        `[...document.querySelectorAll('ul[aria-label="词条列表"] li button')].find((b) => b.querySelector("[class*=name]")?.textContent === "school_uniform")`,
        "school row",
      );
      await waitFor(`!!document.querySelector('aside[aria-label="school_uniform"]')`, "detail");
      await click("button", "统一资源库中的词条记录…");
      await locate("dialog", "统一资源库中的词条记录");
      await waitFor(`!!document.querySelector("[data-unify-total]")`, "preview");
      const total = await evaluate(`document.querySelector("[data-unify-total]").textContent`);
      await shot("vocab-unify");
      await evaluate(
        `[...document.querySelectorAll('[role=dialog][aria-modal=true] input[type=checkbox]')][0].click()`,
      );
      await click("button", "开始统一");
      await waitFor(
        `window.__descritMock.terms.byNameRow("school uniform").usage === 0 && window.__descritMock.terms.byNameRow("school uniform").deprecated`,
        "unified",
        20000,
      );
      return `rain ${before} → ${after}（含 night）· ${total}`;
    },
  );

  await step("弃用：facing_left 弃用并替代为 from_side；实体：新建角色并关联身份词条", async () => {
    await click("textbox", "包含");
    await key("a", CTRL);
    await typeKeys("facing_left");
    await clickExact(
      `[...document.querySelectorAll('ul[aria-label="词条列表"] li button')].find((b) => b.querySelector("[class*=name]")?.textContent === "facing_left")`,
      "row",
    );
    await waitFor(`!!document.querySelector('aside[aria-label="facing_left"]')`, "detail");
    await click("button", "弃用…");
    await locate("dialog", "弃用…");
    await click("textbox", "替代");
    await typeKeys("from_side");
    await clickExact(
      `[...document.querySelectorAll('[role=listbox][aria-label="替代"] [role=option]')].find((o) => o.textContent.startsWith("from_side"))`,
      "replacement",
    );
    await click("button", "弃用", { within: ["dialog", "弃用…"] });
    await waitFor(
      `window.__descritMock.terms.byNameRow("facing_left").deprecated && window.__descritMock.terms.byNameRow("facing_left").replacedBy === window.__descritMock.terms.byNameRow("from_side").id`,
      "deprecated",
    );
    // 实体
    await click("button", "实体");
    await click("button", "新建实体");
    await waitFor(`!!document.querySelector('aside[aria-label="新建实体"]')`, "editor");
    await evaluate(
      `(() => { const el = [...document.querySelectorAll("aside input")].find((i) => i.maxLength === 120); el.focus(); })()`,
    );
    await typeKeys("Walk Chara");
    await click("textbox", "身份词条");
    await typeKeys("chara_5_");
    await clickExact(
      `[...document.querySelectorAll('[role=listbox][aria-label="身份词条"] [role=option]')].find((o) => o.textContent.startsWith("chara_5_(vale)"))`,
      "identity",
    );
    await clickExact(
      `[...document.querySelectorAll('aside[aria-label="新建实体"] button')].find((b) => b.textContent === "新建")`,
      "create entity",
    );
    await waitFor(
      `window.__descritMock.terms.listEntities(null, "Walk", 10, null).items.length === 1`,
      "entity",
    );
    await shot("vocab-entities");
    return "facing_left → from_side · 实体 Walk Chara";
  });

  await step("拖放：把选中的 3 张拖进手动集合，再拖一张到回收站", async () => {
    await click("a", "~资源库");
    await clickSidebar("全部资源");
    await sleep(400);
    await clickCard(0);
    await clickCard(2, { modifiers: SHIFT });
    await waitFor(`__w.all("toolbar", "批量操作")[0]?.textContent.includes("已选 3 项")`, "3");
    const coll = await evaluate(
      `window.__descritMock.listCollections().find((c) => c.kind === "manual" && c.name === "待清洗")`,
    );
    const ids = await evaluate(
      `__w.cards().slice(0, 3).map((c) => c.getAttribute("data-asset-id"))`,
    );
    const center = (expr) =>
      waitFor(
        `(() => { const el = ${expr}; if (!el) return null; el.scrollIntoView({ block: "center" }); const r = el.getBoundingClientRect();
          return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`,
        "target",
      );
    const dragTo = async (from, to) => {
      await send("Input.setInterceptDrags", { enabled: true });
      const intercepted = new Promise((resolve) => {
        const off = page.on("Input.dragIntercepted", (p) => {
          off();
          resolve(p.data);
        });
      });
      await send("Input.dispatchMouseEvent", { type: "mouseMoved", ...from });
      await send("Input.dispatchMouseEvent", {
        type: "mousePressed",
        ...from,
        button: "left",
        buttons: 1,
        clickCount: 1,
      });
      for (let i = 1; i <= 5; i++) {
        await send("Input.dispatchMouseEvent", {
          type: "mouseMoved",
          x: from.x + i * 8,
          y: from.y + i * 4,
          button: "left",
          buttons: 1,
        });
      }
      const data = await Promise.race([intercepted, sleep(3000).then(() => null)]);
      if (!data) throw new Error("drag not started");
      for (const type of ["dragEnter", "dragOver", "drop"]) {
        await send("Input.dispatchDragEvent", { type, x: to.x, y: to.y, data });
      }
      await send("Input.dispatchMouseEvent", {
        type: "mouseReleased",
        ...to,
        button: "left",
        buttons: 0,
        clickCount: 1,
      });
      await send("Input.setInterceptDrags", { enabled: false });
      return data;
    };
    const card1 = await center(`__w.grid()?.querySelector('[data-asset-index="1"]')`);
    const target = await center(
      `__w.sidebarButton("待清洗")?.closest("li")?.firstElementChild ?? [...document.querySelectorAll("aside li")].find((li) => li.textContent.startsWith("待清洗"))?.firstElementChild`,
    );
    const before = coll?.asset_count ?? 0;
    const data = await dragTo(card1, target);
    await toastWith("已加入");
    const added = await evaluate(
      `window.__descritMock.listCollections().find((c) => c.name === "待清洗").asset_count`,
    );
    if (added !== before + 3) throw new Error(`collection ${before} → ${added}`);
    const types = data.items.map((i) => i.mimeType);
    // 只拖一张（不在选择中的卡片）到回收站
    const card5 = await center(`__w.grid()?.querySelector('[data-asset-index="5"]')`);
    const dragged = await evaluate(
      `__w.grid()?.querySelector('[data-asset-index="5"]').getAttribute("data-asset-id")`,
    );
    const trash = await center(`__w.sidebarButton("回收站")`);
    const one = await dragTo(card5, trash);
    await toastWith("移入回收站");
    await waitFor(`window.__descritMock.getAsset(${J(dragged)}).status === "trashed"`, "trashed");
    const oneTypes = one.items.map((i) => i.mimeType);
    if (!oneTypes.includes("DownloadURL") && !oneTypes.includes("downloadurl")) {
      throw new Error(`single drag types: ${oneTypes.join(",")}`);
    }
    void ids;
    return `3 张 → 待清洗（${before} → ${added}）· 1 张 → 回收站 · 拖动数据 ${types.join(" / ")} | ${oneTypes.join(" / ")}`;
  });

  // ----- M3：数据集与编译（plan M3 §4.6 F6） -----
  // 从当前筛选新建数据集 → 用预设新建目标并绑定 → 概览漏斗与跳转 → 预览并在编辑器中调整规则 → 新建构建 →
  // 查看产物与 diff → 修补 → 再建一次构建并对比（过期修补 → 问题队列 → 沿用修补）→ 导出到服务器目录与下载 zip。

  /** 原生 select：聚焦后用方向键选到目标值（Linux / Windows 上关闭状态的 select 按方向键即改变选择并触发 change） */
  const chooseOption = async (selectExpr, value, label) => {
    const info = await waitFor(
      `(() => { const s = ${selectExpr}; if (!s) return null;
        const target = [...s.options].findIndex((o) => o.value === ${J(value)});
        if (target < 0) return null; s.focus(); return { cur: s.selectedIndex, target }; })()`,
      `select ${label}`,
    );
    const k = info.target > info.cur ? "ArrowDown" : "ArrowUp";
    for (let i = 0; i < Math.abs(info.target - info.cur); i++) await key(k);
    await waitFor(`(${selectExpr})?.value === ${J(value)}`, `selected ${label}`, 3000);
  };
  /** label 包住的输入框（行标签为 text）获得焦点并全选 */
  const focusLabeled = (text) =>
    waitFor(
      `(() => { const lab = [...document.querySelectorAll("label")].find((l) => l.firstElementChild?.textContent === ${J(text)});
        const el = lab?.querySelector("input,textarea"); if (!el) return null; el.focus(); el.select?.(); return true; })()`,
      `field ${text}`,
    );
  const DS = "走查数据集";
  const LORA = "走查 LoRA";
  let dsId = "";
  let targetId = "";
  let build1 = "";
  let build2 = "";
  let patchedAsset = "";
  const toDataset = async (tab) => {
    await click("a", "~数据集");
    await waitFor(`location.pathname === "/datasets"`, "datasets");
    await click("button", DS);
    await waitFor(`location.pathname === ${J(`/datasets/${dsId}`)}`, "dataset");
    if (tab) {
      await click("[role=tab]", tab);
      await waitFor(
        `[...document.querySelectorAll("[role=tab]")].some((b) => b.textContent === ${J(tab)} && b.getAttribute("aria-selected") === "true")`,
        `tab ${tab}`,
      );
    }
  };

  await step(
    "M3 新建数据集：资源库 verified 筛选 → 批量操作「新建数据集…」→ 当前筛选",
    async () => {
      await go("/library?mock-assets=3000&mock-idle");
      await waitFor("__w.cards().length > 20", "cards");
      await clickSidebar("verified");
      await waitFor(`location.search.includes("state=verified")`, "verified filter");
      const total = await waitFor(
        `(() => { const n = __w.total(); const db = window.__descritMock;
        return n !== null && n === db.queryAssets({ filter: { status: "active", review_states: ["verified"] }, limit: 1 }).total ? n : null; })()`,
        "verified total",
      );
      await clickCard(0);
      await click("button", "新建数据集…", { within: ["toolbar", "批量操作"] });
      await locate("dialog", "新建数据集");
      await click("button", "当前筛选", { within: ["dialog", "新建数据集"] });
      await waitFor(
        `Number(document.querySelector("[data-source-count]")?.textContent.replace(/[^\\d]/g, "")) === ${total}`,
        "source count",
      );
      await focusModalInput(0);
      await type(DS);
      await shot("m3-create-dataset");
      await click("button", "新建数据集", { within: ["dialog", "新建数据集"] });
      await waitFor(`/^\\/datasets\\/[0-9A-Z]{26}$/.test(location.pathname)`, "dataset page");
      dsId = await evaluate(`location.pathname.split("/").pop()`);
      const members = await mock(`db.getDataset(${J(dsId)}).member_count`);
      if (members !== total) throw new Error(`members ${members} ≠ total ${total}`);
      await waitFor(`document.querySelector("h1")?.textContent === ${J(DS)}`, "title");
      await shot("m3-dataset-overview-empty");
      return `成员 ${members} = 资源库 verified ${total}`;
    },
  );

  await step(
    "M3 目标：从预设「角色 LoRA · booru」新建 profile，绑定实体与触发词，卡片没有配置问题",
    async () => {
      await click("[role=tab]", "目标");
      await click("button", "新建目标");
      await locate("dialog", "新建目标");
      await focusModalInput(0);
      await typeKeys("chara");
      await click("button", "从预设新建…", { within: ["dialog", "新建目标"] });
      const presetSel = `document.querySelector('[role=dialog] select[aria-label="预设"]')`;
      await chooseOption(presetSel, "character_lora", "preset");
      // 名称预填为预设名（种子中已有同名 profile），改为新名称
      await click("textbox", "名称", { within: ["dialog", "新建目标"] });
      await selectAllText();
      await type(LORA);
      await clickExact(`${presetSel}?.closest("span")?.querySelector("button")`, "preset create");
      await toastWith(`已新建「${LORA}」`);
      const profileId = await mock(
        `db.listProfiles().items.find((p) => p.name === ${J(LORA)})?.profile_id ?? null`,
      );
      await waitFor(
        `[...document.querySelectorAll("[role=dialog] select")].some((s) => s.value === ${J(profileId)})`,
        "profile selected",
      );
      // 绑定表单按参数声明生成：entity（实体选择器）与 trigger
      await click("textbox", "entity", { within: ["dialog", "新建目标"] });
      await typeKeys("Chara 8");
      await click("option", "~Chara 8");
      await waitFor(
        `__w.all("textbox", "entity", ["dialog", "新建目标"]).length === 0`,
        "entity picked",
      );
      await click("textbox", "trigger", { within: ["dialog", "新建目标"] });
      await typeKeys("walk_chara");
      await shot("m3-target-dialog");
      await click("button", "新建", { within: ["dialog", "新建目标"] });
      await waitFor(`!!document.querySelector('section[aria-label="chara"]')`, "target card");
      const target = await mock(
        `db.getDataset(${J(dsId)}).targets.find((x) => x.name === "chara")`,
      );
      targetId = target.target_id;
      if (target.problems.length > 0) throw new Error(`problems ${J(target.problems)}`);
      if (target.bindings.trigger !== "walk_chara" || !target.bindings.entity) {
        throw new Error(`bindings ${J(target.bindings)}`);
      }
      await waitFor(
        `!document.querySelector('section[aria-label="chara"] ul[aria-label="配置问题"]') &&
        [...document.querySelectorAll('section[aria-label="chara"] button')].some((b) => b.textContent === "预览" && !b.disabled)`,
        "no problems",
      );
      await shot("m3-target-card");
      return `profile ${LORA} v${target.resolved_version} · bindings entity + trigger`;
    },
  );

  await step(
    "M3 概览漏斗：加入 10 张 draft，审核状态一级的阻塞数跳到资源库，总数一致",
    async () => {
      await click("a", "~资源库");
      await waitFor(`location.pathname.startsWith("/library")`, "library");
      await clickSidebar("draft");
      await waitFor(`location.search.includes("state=draft")`, "draft filter");
      await sleep(400);
      await clickCard(0);
      await clickCard(9, { modifiers: SHIFT });
      await waitFor(`__w.all("toolbar", "批量操作")[0]?.textContent.includes("已选 10 项")`, "10");
      await click("button", "加入数据集…", { within: ["toolbar", "批量操作"] });
      await click("menuitem", `~${DS}`);
      await toastWith(`已加入「${DS}」10 项`);
      await toDataset(null);
      const jump = `document.querySelector('[data-funnel-level="state"] [data-jump="review_state"]')`;
      const blocked = await waitFor(
        `(() => { const b = ${jump}; return b ? Number(b.textContent.split("−")[1]?.replace(/[^\\d]/g, "")) : null; })()`,
        "blocked",
      );
      const funnel = await mock(`db.datasetFunnel(${J(dsId)})`);
      const tf = funnel.targets[0];
      if (blocked !== funnel.members - tf.state_ok || blocked !== 10) {
        throw new Error(`blocked ${blocked} vs ${funnel.members - tf.state_ok}`);
      }
      await shot("m3-funnel");
      await clickExact(jump, "funnel jump");
      await waitFor(
        `location.pathname === "/library" && location.search.includes("dataset=${dsId}")`,
        "jump",
      );
      const state = await evaluate(`new URLSearchParams(location.search).get("state")`);
      await waitFor(`__w.total() === ${blocked}`, "library total = blocked");
      await waitFor(`document.body.textContent.includes(${J(`数据集 · ${DS}`)})`, "dataset chip");
      await shot("m3-funnel-jump");
      return `成员 ${funnel.members} → 审核状态 ${tf.state_ok}（−${blocked}）→ 资源库 state=${state} 共 ${blocked} 项`;
    },
  );

  await step(
    "M3 预览目标；在 profile 编辑器中改渲染规则（预览随之变化，未保存），保存为 v2",
    async () => {
      await toDataset("目标");
      await clickExact(
        `[...document.querySelectorAll('section[aria-label="chara"] button')].find((b) => b.textContent === "预览")`,
        "preview button",
      );
      await waitFor(`location.pathname.endsWith("/preview")`, "preview page");
      await waitFor(
        `document.querySelectorAll('ul[aria-label="样本"] li').length === 50`,
        "50 samples",
      );
      const skipped = await waitFor(
        `document.querySelector("[data-preview-skipped]")?.getAttribute("data-preview-skipped")`,
        "skipped",
      );
      await waitFor(
        `document.querySelectorAll('[data-segment]').length > 0 || !!document.querySelector("[data-output-text]")`,
        "diff",
      );
      await shot("m3-preview-target");
      await click("a", "目标");
      await waitFor(`location.search.includes("tab=targets")`, "targets tab");
      await clickExact(
        `[...document.querySelectorAll('section[aria-label="chara"] button')].find((b) => b.textContent === "编辑 profile")`,
        "edit profile",
      );
      // 编辑器按需加载：路由切换以 transition 渲染，加载完成之前仍显示目标页（卡片上也有「预览」），等编辑器出现再点
      await waitFor(
        `location.pathname.startsWith("/profiles/") && !!document.querySelector('nav[aria-label="编译配置"]')`,
        "editor",
      );
      await click("button", "预览");
      const panel = `document.querySelector('aside[aria-label="预览"]')`;
      await chooseOption(`${panel}?.querySelector("select")`, dsId, "preview dataset");
      // 绑定预填为该数据集中使用这个 profile 的目标（chara）的绑定：entity 显示实体名，trigger 为 walk_chara
      await waitFor(
        `__w.all("textbox", "entity", ["aside", "预览"]).length === 0 && ${panel}?.textContent.includes("Chara 8") &&
        __w.all("textbox", "trigger", ["aside", "预览"])[0]?.value === "walk_chara"`,
        "prefilled bindings",
      );
      await waitFor(
        `${panel}?.querySelectorAll('ul[aria-label="样本"] li').length === 50`,
        "panel samples",
      );
      // 选一个没有被跳过的样本
      const SKIP = ["审核状态", "分级", "无词条", "无 NL", "无区域条目", "删除后为空"];
      await clickExact(
        `[...${panel}.querySelectorAll('ul[aria-label="样本"] li')].find((li) => !${J(SKIP)}.some((s) => li.textContent.includes(s)))?.querySelector("button")`,
        "ok sample",
      );
      const before = await waitFor(
        `${panel}?.querySelector("[data-output-text]")?.textContent`,
        "output before",
      );
      await click("button", "渲染", { within: ["nav", "编译配置"] });
      await chooseOption(
        `document.querySelector('select[aria-label="下划线"]')`,
        "keep",
        "underscore",
      );
      const after = await waitFor(
        `(() => { const t = ${panel}?.querySelector("[data-output-text]")?.textContent; return t && t !== ${J(before)} ? t : null; })()`,
        "preview changed",
        15000,
      );
      await waitFor(`document.body.textContent.includes("未保存")`, "dirty");
      await shot("m3-editor-preview");
      await click("button", "保存为新版本");
      await toastWith("已保存 v2");
      const v = await mock(
        `db.listProfiles().items.find((p) => p.name === ${J(LORA)}).current_version`,
      );
      if (v !== 2) throw new Error(`version ${v}`);
      return `预览跳过 ${skipped} · 「${before.slice(0, 40)}…」→「${after.slice(0, 40)}…」· v${v}`;
    },
  );

  await step("M3 新建构建：运行完成；打开产物，diff 有片段", async () => {
    await click("a", "~数据集");
    await waitFor(`location.pathname === "/datasets"`, "datasets");
    await click("button", DS);
    await click("[role=tab]", "构建");
    await click("button", "新建构建");
    await locate("dialog", "新建构建");
    await focusModalInput(0);
    await typeKeys("walk1");
    await click("button", "构建", { within: ["dialog", "新建构建"] });
    await waitFor(`/\\/builds\\/[0-9A-Z]{26}$/.test(location.pathname)`, "build page");
    build1 = await evaluate(`location.pathname.split("/").pop()`);
    await waitFor(
      `window.__descritMock.getBuild(${J(build1)}).runs.every((r) => r.status === "done")`,
      "run done",
      60000,
    );
    await waitFor(
      `[...document.querySelectorAll("[data-run-card] span")].some((s) => s.textContent === "完成")`,
      "done badge",
    );
    const run = await mock(`db.getBuild(${J(build1)}).runs[0]`);
    await click("[role=tab]", `~正常`);
    // 等筛选后的列表稳定（总数为正常的数量、可见的行都是「正常」）再点行：换筛选时列表会先清空再填上
    await waitFor(
      `(() => { const rows = [...document.querySelectorAll('ul[aria-label="产物"] li')];
        return location.search.includes("filter=ok") && document.body.textContent.includes(${J(`${run.stats.ok.toLocaleString("en-US")} 项`)}) &&
          rows.length > 0 && rows.every((li) => li.textContent.includes("正常")); })()`,
      "ok list",
    );
    await sleep(300);
    await clickExact(`document.querySelector('ul[aria-label="产物"] li button')`, "first output");
    await waitFor(`location.search.includes("asset=")`, "output selected");
    const kinds = await waitFor(
      `(() => { const segs = [...document.querySelectorAll('aside[aria-label="产物详情"] [data-segment]')].map((e) => e.getAttribute("data-segment"));
        return segs.length > 0 ? [...new Set(segs)].join(" / ") : null; })()`,
      "segments",
    );
    patchedAsset = await evaluate(`new URLSearchParams(location.search).get("asset")`);
    await shot("m3-output-detail");
    const st = run.stats;
    return `#1 正常 ${st.ok} · 跳过 ${Object.values(st.skipped).reduce((a, b) => a + b, 0)} · 片段 ${kinds}`;
  });

  await step("M3 修补：在修补编辑器中写入，产物改为已修补", async () => {
    await waitFor(
      `(() => { const ta = document.querySelector('textarea[aria-label="修补文本"]'); if (!ta) return null;
        ta.focus(); ta.setSelectionRange(ta.value.length, ta.value.length); return true; })()`,
      "patch textarea",
    );
    await typeKeys(", walk_patch");
    await click("button", "保存修补");
    await toastWith("已保存修补");
    const runId = await mock(`db.getBuild(${J(build1)}).runs[0].run_id`);
    await waitFor(
      `window.__descritMock.getOutput(${J(runId)}, ${J(patchedAsset)}).status === "patched"`,
      "patched",
    );
    const text = await mock(`db.getOutput(${J(runId)}, ${J(patchedAsset)}).text`);
    if (!text.endsWith(", walk_patch")) throw new Error(`text ${text}`);
    await shot("m3-patch-saved");
    return text.slice(-40);
  });

  await step(
    "M3 改基准 → 再建构建 → 与上一次对比 → 修补过期进入问题队列 →「打开」→ 沿用修补",
    async () => {
      await mock(`(() => { const id = ${J(patchedAsset)}; const b = db.getBaseline(id);
      const extra = ["rain", "night", "umbrella"].find((x) => !b.content.tags.includes(x));
      db.commitBaseline(id, { action: "verify", expected_revision: b.revision, content: { ...b.content, tags: [...b.content.tags, extra] } });
      return true; })()`);
      await click("a", "~数据集");
      await waitFor(`location.pathname === "/datasets"`, "datasets");
      await click("button", DS);
      await click("[role=tab]", "构建");
      await click("button", "新建构建");
      await locate("dialog", "新建构建");
      await focusModalInput(0);
      await typeKeys("walk2");
      await click("button", "构建", { within: ["dialog", "新建构建"] });
      await waitFor(
        `/\\/builds\\/[0-9A-Z]{26}$/.test(location.pathname) && !location.pathname.endsWith(${J(build1)})`,
        "build 2",
      );
      build2 = await evaluate(`location.pathname.split("/").pop()`);
      await waitFor(
        `window.__descritMock.getBuild(${J(build2)}).runs.every((r) => r.status === "done")`,
        "run 2 done",
        60000,
      );
      // 构建详情随 builds.changed 刷新（400 ms 合并）
      await waitFor(
        `[...document.querySelectorAll("[data-run-card] span")].some((s) => s.textContent === "完成")`,
        "done badge 2",
      );
      await click("button", "与上一次对比");
      await waitFor(`document.body.textContent.includes("对比 #1")`, "compare");
      const counts = await waitFor(
        `(() => { const read = (root) => Object.fromEntries([...root.querySelectorAll("button")].map((b) => [b.children[1]?.textContent, Number(b.children[0]?.textContent.replace(/[^\\d]/g, ""))]));
        const sec = document.querySelector('section[aria-label="对比"]'); const t = document.querySelector("[data-compare-target]");
        if (!sec || !t) return null; return { members: read(sec.querySelector("div")), target: read(t) }; })()`,
        "compare counts",
      );
      const summary = await mock(`db.compareBuilds(${J(build2)}, null)`);
      if (counts.members.修订变化 !== summary.members.revised || summary.members.revised < 1) {
        throw new Error(`revised ${J(counts.members)} vs ${summary.members.revised}`);
      }
      if (counts.target.变化 !== summary.targets[0].changed || summary.targets[0].changed < 1) {
        throw new Error(`changed ${J(counts.target)} vs ${summary.targets[0].changed}`);
      }
      await clickExact(
        `[...document.querySelectorAll("[data-compare-target] button")].find((b) => b.children[1]?.textContent === "变化")`,
        "changed outputs",
      );
      await waitFor(
        `document.querySelectorAll('ul[aria-label="变化"] li').length === ${summary.targets[0].changed}`,
        "changes list",
      );
      await shot("m3-compare");
      // 问题队列 → 修补过期 → 打开
      await click("a", "~问题");
      await waitFor(`location.pathname === "/issues"`, "issues");
      await click("button", "~修补过期", { within: ["nav", "问题"] });
      await waitFor(`location.search.includes("kind=patch_stale")`, "patch_stale group");
      const subject = `${DS} › chara · #2`;
      await clickExact(
        `[...document.querySelectorAll('ul[aria-label="问题列表"] li')].find((li) => li.textContent.includes(${J(subject)}))?.querySelector("button:not([aria-label])")`,
        "open issue",
      );
      await waitFor(
        `location.pathname.endsWith(${J(build2)}) && location.search.includes(${J(`asset=${patchedAsset}`)})`,
        "output from issue",
      );
      await locate("button", "沿用修补");
      await waitFor(`!!document.querySelector("[data-patch-stale]")`, "stale banner");
      await shot("m3-stale-patch");
      await click("button", "沿用修补");
      await toastWith("已沿用修补");
      await waitFor(
        `window.__descritMock.listPatches(${J(targetId)}, true, 10, null).items.length === 0`,
        "not stale",
      );
      const open = await mock(`db.issueStats().open_by_kind.patch_stale`);
      return `成员修订变化 ${summary.members.revised} · 产物变化 ${summary.targets[0].changed} · 问题「${subject}」→ 沿用修补 · open patch_stale ${open}`;
    },
  );

  await step(
    "M3 导出：服务器目录（导出根目录 + 相对路径、子目录参数）完成；下载 zip 为 application/zip",
    async () => {
      await click("a", "~数据集");
      await waitFor(`location.pathname === "/datasets"`, "datasets");
      await click("button", DS);
      await click("[role=tab]", "导出");
      await focusLabeled("子目录");
      await typeKeys("10_walk");
      await focusLabeled("相对路径");
      await typeKeys("walk/v1");
      const path = "/srv/descrit/data/exports/walk/v1";
      await waitFor(`document.body.textContent.includes(${J(path)})`, "path preview");
      await click("button", "导出到服务器目录");
      await toastWith(`导出 · ${path}`);
      await waitFor(
        `(() => { const li = [...document.querySelectorAll('ul[aria-label="导出记录"] li')].find((x) => x.textContent.includes(${J(path)}));
        return li?.textContent.includes("完成") ?? false; })()`,
        "export done",
        30000,
      );
      const rec = await mock(`db.listExports(${J(dsId)}, 10, null).items[0]`);
      await shot("m3-export");
      const href = await evaluate(`document.querySelector("a[data-zip]").getAttribute("href")`);
      if (!href.includes("subdir=10_walk")) throw new Error(`href ${href}`);
      // 真实点击下载链接（浏览器开始下载），再用页面中的 fetch 核对响应
      const downloads = [];
      const off = page.on("Page.downloadWillBegin", (p) => downloads.push(p.url));
      await send("Page.setDownloadBehavior", { behavior: "allow", downloadPath: out }).catch(
        () => {},
      );
      await clickExact(`document.querySelector("a[data-zip]")`, "zip link");
      await sleep(1500);
      off();
      const res = await evaluate(
        `fetch(${J(href)}).then(async (r) => { const b = new Uint8Array(await r.arrayBuffer());
        return { status: r.status, type: r.headers.get("content-type"), disposition: r.headers.get("content-disposition"), magic: String.fromCharCode(b[0], b[1]), bytes: b.length }; })`,
      );
      if (res.status !== 200 || res.type !== "application/zip" || res.magic !== "PK") {
        throw new Error(`zip ${J(res)}`);
      }
      // 点击下载链接开始下载的就是这个地址；mock 中下载是导航请求，MSW 的 Service Worker 不处理导航，
      // 浏览器保存的是单页应用的页面，所以 zip 的内容以页面中的 fetch 核对（真实后端直接返回 zip）
      if (!downloads.some((u) => u.endsWith(href))) throw new Error(`downloads ${J(downloads)}`);
      return `导出 ${rec.exported} · 跳过 ${rec.skipped} · ${rec.status} | 点击下载 ${href.split("?")[0]} · fetch ${res.status} ${res.type} ${res.bytes} B`;
    },
  );

  await step("设置 · 模型：测试推理、重新扫描；自动填充来源", async () => {
    await key("Escape");
    await click("button", "Descrit 菜单");
    await click("menuitem", "设置");
    await click("button", "~模型");
    await waitFor(`document.body.textContent.includes("ONNX Runtime 1.22.0")`, "runtime");
    const row = await waitFor(
      `(() => { const tr = [...document.querySelectorAll("tr")].find((r) => r.textContent.includes("wd-vit-tagger-v3"));
        const b = tr?.querySelector("button"); if (!b) return null; const r = b.getBoundingClientRect();
        return { x: r.left + r.width / 2, y: r.top + r.height / 2 }; })()`,
      "test button",
    );
    await mouse(row);
    await waitFor(
      `/CPU · 加载 \\d+ ms · 推理 \\d+ ms/.test(document.body.textContent)`,
      "test result",
    );
    await click("button", "重新扫描");
    await shot("settings-models");
    await click("button", "自动填充来源");
    await waitFor(`!!document.querySelector("#settings-autofill-tags")`, "autofill");
    await shot("settings-autofill");
    await key("Escape");
    return await evaluate(
      `document.body.textContent.match(/CPU · 加载 \\d+ ms · 推理 \\d+ ms/)?.[0] ?? ""`,
    );
  });

  // ----- 设置与主题 -----

  await step("设置：外观（浅色 / 深色）与关于", async () => {
    await click("button", "Descrit 菜单");
    await click("menuitem", "设置");
    // 设置弹窗定位到上次所在的分区（之前的步骤停在「自动填充来源」）
    await click("button", "外观");
    await click("button", "浅色");
    await waitFor(`document.documentElement.dataset.theme === "light"`, "light");
    await key("Escape");
    await go("/library?mock-assets=3000&mock-idle");
    await waitFor("__w.cards().length > 20", "cards");
    await sleep(600);
    await shot("library-light");
    await click("button", "Descrit 菜单");
    await click("menuitem", "关于");
    await waitFor(
      `__w.all("dialog")[0]?.textContent.includes(window.__descritMock.meta.version)`,
      "about version",
    );
    await shot("about");
    await click("button", "外观");
    await click("button", "深色");
    await waitFor(`document.documentElement.dataset.theme === "dark"`, "dark");
    await key("Escape");
  });

  // ----- 鉴权 -----

  await step("解锁：无会话时显示，输入 token 后加载", async () => {
    await go("/library?mock-assets=500&mock-locked");
    await locate("dialog", "解锁");
    await shot("unlock");
    await click("textbox", "访问 token");
    await typeKeys("mock-token");
    await key("Enter");
    await waitFor(`__w.all("dialog", "解锁").length === 0 && __w.cards().length > 10`, "unlocked");
  });

  await step("启动 token：#token= 换取会话并移出地址栏", async () => {
    // 换一个查询参数，保证是完整的页面加载（只改片段不会重新启动应用）
    await evaluate(
      `location.assign("/library?mock-assets=500&mock-locked&boot=token#token=mock-token")`,
    );
    await sleep(300);
    await waitFor("document.readyState === 'complete' && !!window.__w", "load");
    await waitFor(`__w.cards().length > 10`, "cards");
    const hash = await evaluate("location.hash");
    const locked = await evaluate(`__w.all("dialog", "解锁").length`);
    if (hash !== "" || locked !== 0) throw new Error(`hash=${hash} locked=${locked}`);
  });
} finally {
  await page.close();
  rmSync(fixtures, { recursive: true, force: true });
}

const failed = results.filter((r) => !r.ok);
console.log(`\n${results.length - failed.length}/${results.length} passed · screenshots: ${out}`);
writeFileSync(join(out, "results.json"), JSON.stringify(results, null, 2));
process.exit(failed.length > 0 ? 1 : 0);
