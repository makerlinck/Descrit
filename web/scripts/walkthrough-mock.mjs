// F6 走查：在真实浏览器中对 mock 构建走完导入、浏览、集合、回收站、任务队列全流程。
// 用真实的鼠标与键盘事件（Input.dispatch*），上传用 DOM.setFileInputFiles 选择真实文件，
// 因此会经过浏览器的 XHR 与 MSW 的 Service Worker。每一步记录结果并截图。
//
// 用法（在 web/ 下）：
//   npx vite build --mode mock && npx vite preview --mode mock --port 4173 &
//   CHROME=/path/to/chromium OUT=/tmp/walkthrough node scripts/walkthrough-mock.mjs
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

async function step(name, fn) {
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
    await key("j");
    await waitFor(`!location.search.includes("asset=${id}")`, "J next");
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
    jobsBefore = await waitFor(`__w.total() > 2000 && __w.total()`, "all assets total");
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

  // ----- 设置与主题 -----

  await step("设置：外观（浅色 / 深色）与关于", async () => {
    await click("button", "Descrit 菜单");
    await click("menuitem", "设置");
    await click("button", "浅色");
    await waitFor(`document.documentElement.dataset.theme === "light"`, "light");
    await key("Escape");
    await go("/library?mock-assets=3000&mock-idle");
    await waitFor("__w.cards().length > 20", "cards");
    await sleep(600);
    await shot("library-light");
    await click("button", "Descrit 菜单");
    await click("menuitem", "关于");
    await waitFor(`__w.all("dialog")[0]?.textContent.includes("0.1.0")`, "about version");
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
