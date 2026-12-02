// 标注模式的 NL 区：片段链接的高亮（线型按 origin）与列表、悬停或聚焦链接时高亮条目、
// 编辑时平移（键入、粘贴、输入法组合）与失效后的撤销、选中文字后添加链接（拒绝交叉）、
// 保存时去掉失效的词条，以及 NL 提议卡片（门槛逐项、统计、差异、接受与拒绝）。
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import type { BaselineItem, BaselineSaveDraft, NlLink } from "../../api/types";
import { t } from "../../i18n/zh";
import { draftStore, edit, removeTag, undo } from "../../lib/draft";
import type { MockDb } from "../../mocks/db";
import { openAnnotate, pickAsset } from "../../test/annotate";
import { recordRequests } from "../../test/renderApp";

const commits = (rec: ReturnType<typeof recordRequests>) =>
  rec.requests.filter((r) => r.method === "POST" && /\/baseline$/.test(r.path));

const ITEM: BaselineItem = {
  id: "it_testlamp0001",
  label: "object",
  text: "paper lamp",
  content: null,
  bbox: [-20, -20, 20, 20],
  terms: [],
};

/** 基准中至少有 3 个词条、还没有 NL 的资源 */
const picked = () =>
  pickAsset((a, db) => {
    const c = db.getBaseline(a.asset_id).content;
    return c.tags.length >= 3 && c.nl === null && a.pending_proposals === 0;
  });

interface Fixture {
  nl: string;
  tags: string[];
  links: NlLink[];
  /** 链接覆盖的文字 */
  words: string[];
}

/** 预置 NL：三个词条各一条链接（model、surface、human，human 那条指向条目） */
function seedNl(db: MockDb, id: string): Fixture {
  const b = db.getBaseline(id);
  const tags = b.content.tags.slice(0, 3);
  const words = tags.map((n) => n.replace(/_/g, " "));
  let nl = "A";
  const links: NlLink[] = [];
  const origins = ["model", "surface", "human"] as const;
  const joins = [" ", " with ", ", beside the "];
  words.forEach((w, i) => {
    nl += joins[i];
    links.push({
      span: [nl.length, nl.length + w.length],
      terms: [tags[i] as string],
      item: i === 2 ? ITEM.id : null,
      origin: origins[i] as NlLink["origin"],
    });
    nl += w;
  });
  nl += ".";
  db.commitBaseline(id, {
    action: "save_draft",
    expected_revision: b.revision,
    content: { ...b.content, nl, nl_links: links, items: [...b.content.items, ITEM] },
  });
  return { nl, tags, links, words };
}

async function open(setup?: (db: MockDb, id: string) => void, opts = {}) {
  const { asset } = picked();
  const id = asset.asset_id;
  let fx: Fixture | null = null;
  const r = await openAnnotate(id, opts, (db) => {
    fx = seedNl(db, id);
    setup?.(db, id);
  });
  const area = screen.getByRole("textbox", { name: t.review.nlInput }) as HTMLTextAreaElement;
  await waitFor(() => expect(area.value).toBe(fx?.nl));
  if (!fx) throw new Error("fixture");
  return { ...r, id, fx: fx as Fixture, area };
}

/** 镜像层中各链接的 [文字, origin] */
function mirrorLinks(area: HTMLTextAreaElement): [string, string][] {
  const mirror = area.parentElement?.querySelector('[aria-hidden="true"]');
  return [...(mirror?.querySelectorAll<HTMLElement>("[data-link]") ?? [])].map((el) => [
    el.textContent ?? "",
    el.dataset.origin ?? "",
  ]);
}

const linkList = () => screen.getByRole("list", { name: new RegExp(`^${t.nlLinks.title}`) });
const draftLinks = (id: string) => draftStore.get(id)?.content.nl_links ?? [];
const draftText = (id: string) => draftStore.get(id)?.content.nl ?? "";
/** 草稿中各链接覆盖的文字 */
const draftWords = (id: string) =>
  draftLinks(id).map((l) => draftText(id).slice(l.span[0], l.span[1]));

/** 选中 textarea 中的一段（React 的 onSelect 在 keyup 时比较选区） */
function select(area: HTMLTextAreaElement, start: number, end: number) {
  act(() => {
    area.focus();
    area.setSelectionRange(start, end);
  });
  fireEvent.keyUp(area, { key: "Shift" });
}

describe("NL 片段链接", () => {
  it("镜像层按 origin 区分线型；列表给出片段、词条、条目与来源；悬停或聚焦时高亮片段与条目", async () => {
    const { area, fx, viewer } = await open();
    expect(mirrorLinks(area)).toEqual([
      [fx.words[0], "model"],
      [fx.words[1], "surface"],
      [fx.words[2], "human"],
    ]);
    const rows = within(linkList()).getAllByRole("listitem");
    expect(rows).toHaveLength(3);
    expect(screen.getByRole("heading", { name: `${t.nlLinks.title} (3)` })).toBeInTheDocument();
    // 来源不只靠颜色：每行有带名称的图标
    expect(within(rows[0] as HTMLElement).getByRole("img", { name: t.nlLinks.origin.model }));
    expect(within(rows[1] as HTMLElement).getByRole("img", { name: t.nlLinks.origin.surface }));
    expect(within(rows[2] as HTMLElement).getByRole("img", { name: t.nlLinks.origin.human }));
    expect(rows[2]).toHaveTextContent(`“${fx.words[2]}”`);
    expect(rows[2]).toHaveTextContent(/#\d+ object/);

    // 键盘：Tab 到删除按钮即聚焦这一行，片段与条目随之高亮
    const del = within(rows[2] as HTMLElement).getByRole("button", {
      name: t.nlLinks.remove(fx.words[2] as string),
    });
    act(() => del.focus());
    const box = viewer.querySelector(`[data-item="${ITEM.id}"]`);
    expect(box).toHaveAttribute("data-highlighted", "true");
    const active = area.parentElement?.querySelector("[data-active]");
    expect(active?.textContent).toBe(fx.words[2]);
    act(() => del.blur());
    expect(box).not.toHaveAttribute("data-highlighted");

    // 删除一条
    const user = userEvent.setup();
    await user.click(del);
    expect(within(linkList()).getAllByRole("listitem")).toHaveLength(2);
  });

  it("镜像层叠在 textarea 的内边距盒上：与其同宽同高（不含边框与滚动条）", async () => {
    const { area } = await open();
    const mirror = area.parentElement?.querySelector<HTMLElement>('[aria-hidden="true"]');
    const box = { offsetLeft: 0, offsetTop: 0, clientLeft: 1, clientTop: 1, clientWidth: 412 };
    for (const [k, v] of Object.entries({ ...box, clientHeight: 96 }))
      Object.defineProperty(area, k, { configurable: true, value: v });
    fireEvent.scroll(area);
    expect(mirror?.style.left).toBe("1px");
    expect(mirror?.style.top).toBe("1px");
    expect(mirror?.style.width).toBe("412px");
    expect(mirror?.style.height).toBe("96px");
  });

  it("在链接之前键入与粘贴：链接随文字平移；在链接内部键入：失效，「撤销」恢复文字与链接", async () => {
    const { area, fx, id } = await open();
    const user = userEvent.setup();
    await user.type(area, "Look: ", { initialSelectionStart: 0, initialSelectionEnd: 0 });
    expect(area.value).toBe(`Look: ${fx.nl}`);
    expect(mirrorLinks(area).map(([w]) => w)).toEqual(fx.words);
    expect(draftLinks(id).map((l) => l.span)).toEqual(
      fx.links.map((l) => [(l.span[0] ?? 0) + 6, (l.span[1] ?? 0) + 6]),
    );

    act(() => area.setSelectionRange(0, 0));
    await user.paste("Pasted sentence here. ");
    expect(mirrorLinks(area).map(([w]) => w)).toEqual(fx.words);
    expect(screen.queryByRole("status")).toBeNull();

    // 在第一条链接的中间键入
    const beforeZ = area.value;
    const inside = area.value.indexOf(fx.words[0] as string) + 1;
    await user.type(area, "Z", { initialSelectionStart: inside, initialSelectionEnd: inside });
    expect(await screen.findByRole("status")).toHaveTextContent(t.nlLinks.dropped(1));
    expect(mirrorLinks(area).map(([w]) => w)).toEqual(fx.words.slice(1));
    await user.click(screen.getByRole("button", { name: new RegExp(`^${t.nlLinks.undo}`) }));
    // 只撤销失效的这一步，之前的键入与粘贴不受影响
    expect(area.value).toBe(beforeZ);
    expect(mirrorLinks(area).map(([w]) => w)).toEqual(fx.words);
    expect(screen.queryByRole("status")).toBeNull();
    expect(area).toHaveFocus();
  });

  it("链接失效之后在 NL 中按 Ctrl+Z：撤销这一步（连同链接）", async () => {
    const { area, fx, id } = await open();
    const user = userEvent.setup();
    const end = fx.links[2]?.span[1] ?? 0;
    // 从第三条链接的末尾删除一个字符
    await user.type(area, "{Backspace}", { initialSelectionStart: end, initialSelectionEnd: end });
    expect(screen.getByRole("status")).toHaveTextContent(t.nlLinks.dropped(1));
    expect(draftLinks(id)).toHaveLength(2);
    await user.keyboard("{Control>}z{/Control}");
    expect(area.value).toBe(fx.nl);
    expect(draftLinks(id)).toEqual(fx.links);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("输入法组合：组合期间不记撤销步，草稿中的文字与链接始终一致；结束时记一步；重复的 input 不再平移", async () => {
    const { area, fx, id } = await open();
    const at = fx.links[1]?.span[0] ?? 0;
    const before = fx.nl.slice(0, at);
    const after = fx.nl.slice(at);
    const steps = draftStore.get(id)?.undo.length ?? 0;
    act(() => {
      area.focus();
      area.setSelectionRange(at, at);
    });
    fireEvent.compositionStart(area);
    // 拼音逐步上屏前的中间文字：插在第二条链接的起点
    for (const mid of ["n", "ni", "nih"]) {
      fireEvent.change(area, { target: { value: `${before}${mid}${after}` } });
      expect(draftText(id)).toBe(`${before}${mid}${after}`);
      expect(draftWords(id)).toEqual(fx.words);
      expect(mirrorLinks(area).map(([w]) => w)).toEqual(fx.words);
      expect(draftStore.get(id)?.undo.length).toBe(steps);
    }
    const final = `${before}你好${after}`;
    fireEvent.change(area, { target: { value: final } });
    act(() => area.setSelectionRange(at + 2, at + 2));
    fireEvent.compositionEnd(area);
    const shifted = fx.links.map((l, i) =>
      i === 0 ? l : { ...l, span: [(l.span[0] ?? 0) + 2, (l.span[1] ?? 0) + 2] },
    );
    expect(draftLinks(id)).toEqual(shifted);
    expect(draftStore.get(id)?.undo.length).toBe(steps + 1);
    // 部分浏览器在 compositionend 之后再发一次同样的 input
    fireEvent.change(area, { target: { value: final } });
    expect(draftLinks(id)).toEqual(shifted);
    expect(draftStore.get(id)?.undo.length).toBe(steps + 1);
    expect(screen.queryByRole("status")).toBeNull();
    expect(mirrorLinks(area).map(([w]) => w)).toEqual(fx.words);
    // 撤销这一步：回到组合开始前
    act(() => draftStore.update(id, undo));
    expect(draftText(id)).toBe(fx.nl);
    expect(draftLinks(id)).toEqual(fx.links);
  });

  it("输入法组合被取消（文字回到组合开始前）：草稿恢复原来的文字与链接，不记撤销步", async () => {
    const { area, fx, id } = await open();
    const at = fx.links[1]?.span[0] ?? 0;
    const steps = draftStore.get(id)?.undo.length ?? 0;
    act(() => {
      area.focus();
      area.setSelectionRange(at, at);
    });
    fireEvent.compositionStart(area);
    fireEvent.change(area, { target: { value: `${fx.nl.slice(0, at)}ni${fx.nl.slice(at)}` } });
    expect(draftText(id)).not.toBe(fx.nl);
    // 取消时浏览器直接把文字还原，不一定再发 input
    area.value = fx.nl;
    fireEvent.compositionEnd(area);
    expect(draftText(id)).toBe(fx.nl);
    expect(draftLinks(id)).toEqual(fx.links);
    expect(draftStore.get(id)?.undo.length).toBe(steps);
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("输入法组合替换了链接覆盖的文字：链接失效，Ctrl+Z 同时恢复文字与链接", async () => {
    const { area, fx, id } = await open();
    const s = fx.links[1]?.span[0] ?? 0;
    const e = fx.links[1]?.span[1] ?? 0;
    const head = fx.nl.slice(0, s);
    const tail = fx.nl.slice(e);
    act(() => {
      area.focus();
      area.setSelectionRange(s, e);
    });
    fireEvent.compositionStart(area);
    for (const mid of ["m", "ma"]) {
      fireEvent.change(area, { target: { value: `${head}${mid}${tail}` } });
      // 组合中被替换的链接已不在草稿中，其余的跟着文字
      expect(draftWords(id)).toEqual([fx.words[0], fx.words[2]]);
    }
    fireEvent.change(area, { target: { value: `${head}猫${tail}` } });
    act(() => area.setSelectionRange(s + 1, s + 1));
    fireEvent.compositionEnd(area);
    expect(screen.getByRole("status")).toHaveTextContent(t.nlLinks.dropped(1));
    expect(draftLinks(id)).toHaveLength(2);
    const user = userEvent.setup();
    await user.keyboard("{Control>}z{/Control}");
    expect(area.value).toBe(fx.nl);
    expect(draftText(id)).toBe(fx.nl);
    expect(draftLinks(id)).toEqual(fx.links);
  });

  it("输入法组合的两次 input 间隔超过 1 秒：中间态不进入撤销栈，撤销后文字与链接一致", async () => {
    const { area, fx, id } = await open();
    const at = fx.links[1]?.span[0] ?? 0;
    const before = fx.nl.slice(0, at);
    const after = fx.nl.slice(at);
    let now = Date.now();
    const clock = vi.spyOn(Date, "now").mockImplementation(() => now);
    try {
      act(() => {
        area.focus();
        area.setSelectionRange(at, at);
      });
      fireEvent.compositionStart(area);
      fireEvent.change(area, { target: { value: `${before}n${after}` } });
      now += 1500;
      fireEvent.change(area, { target: { value: `${before}ni${after}` } });
      now += 1500;
      fireEvent.change(area, { target: { value: `${before}你${after}` } });
      act(() => area.setSelectionRange(at + 1, at + 1));
      fireEvent.compositionEnd(area);
    } finally {
      clock.mockRestore();
    }
    expect(draftWords(id)).toEqual(fx.words);
    act(() => draftStore.update(id, undo));
    // 只有一步：直接回到组合开始前，链接与文字一致
    expect(draftText(id)).toBe(fx.nl);
    expect(draftLinks(id)).toEqual(fx.links);
    expect(draftWords(id)).toEqual(fx.words);
  });

  it("选中文字后添加链接（origin 为人工）；与已有链接交叉时拒绝；Esc 关闭并回到 NL", async () => {
    const { area, fx, id } = await open();
    const user = userEvent.setup();
    const linkButton = screen.getByRole("button", { name: t.nlLinks.link });
    expect(linkButton).toBeDisabled();
    // 选中前两条链接之间的 " with "（两端空白会去掉）
    const gap: [number, number] = [fx.links[0]?.span[1] ?? 0, fx.links[1]?.span[0] ?? 0];
    expect(fx.nl.slice(...gap)).toBe(" with ");
    select(area, ...gap);
    expect(linkButton).toBeEnabled();
    await user.click(linkButton);
    const picker = screen.getByRole("group", { name: t.nlLinks.linkSelection("with") });
    const add = within(picker).getByRole("button", { name: t.nlLinks.add });
    expect(add).toBeDisabled();
    await user.click(within(picker).getByRole("checkbox", { name: fx.tags[0] }));
    await user.click(add);
    expect(screen.queryByRole("group", { name: /^链接「/ })).toBeNull();
    expect(draftLinks(id)[1]).toEqual({
      span: [gap[0] + 1, gap[1] - 1],
      terms: [fx.tags[0]],
      item: null,
      origin: "human",
    });
    expect(area).toHaveFocus();

    // 跨过第一条链接的终点：交叉
    const s0 = (fx.links[0]?.span[0] ?? 0) + 1;
    const e0 = (fx.links[0]?.span[1] ?? 0) + 3;
    select(area, s0, e0);
    await user.click(linkButton);
    const p2 = screen.getByRole("group", { name: t.nlLinks.linkSelection(fx.nl.slice(s0, e0)) });
    await user.click(within(p2).getByRole("radio", { name: /object/ }));
    await user.click(within(p2).getByRole("button", { name: t.nlLinks.add }));
    expect(within(p2).getByRole("alert")).toHaveTextContent(t.nlLinks.crossing);
    expect(draftLinks(id)).toHaveLength(4);
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("group", { name: /^链接「/ })).toBeNull();
    expect(area).toHaveFocus();
    // Esc 只关了选择器，没有离开图片
    expect(screen.getByRole("textbox", { name: t.review.nlInput })).toBeInTheDocument();
  });

  it("保存时去掉不在词条中的链接词条；草稿中的链接仍保留", async () => {
    const { fx, id } = await open();
    act(() =>
      draftStore.update(id, (d) =>
        edit(d, { content: removeTag(d.content, fx.tags[1] as string) }),
      ),
    );
    const rows = within(linkList()).getAllByRole("listitem");
    expect(rows[1]).toHaveTextContent(t.nlLinks.notInTags);
    expect(draftLinks(id)[1]?.terms).toEqual([fx.tags[1]]);
    const rec = recordRequests();
    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: new RegExp(`^${t.review.saveDraft}`) }));
    await waitFor(() => expect(commits(rec)).toHaveLength(1));
    rec.stop();
    const body = commits(rec)[0]?.body as BaselineSaveDraft;
    // 第二条只有那个词条、没有条目：整条去掉
    expect(body.content.nl_links).toEqual([fx.links[0], fx.links[2]]);
  });
});

describe("NL 提议", () => {
  const PROPOSED = "A girl stands in the rain.";
  const inject = (db: MockDb, id: string, fx: () => Fixture) => {
    const tag = fx().tags[0] as string;
    return db.injectProposal(id, {
      kind: "nl",
      provider: "llm:vlm-local/vision-7b",
      nl: PROPOSED,
      links: [{ span: [2, 6], terms: [tag], item: null, origin: "model" }],
      signals: {
        links_total: 4,
        links_dropped: { unaligned: 2, unresolved: 1, crossing: 0 },
        gate: {
          passed: false,
          checks: [
            { name: "english", passed: true, value: null, min: null, max: null },
            { name: "length", passed: true, value: 26, min: 20, max: 2000 },
            { name: "coverage", passed: false, value: 0.31, min: 0.5, max: null },
            { name: "unaligned_ratio", passed: false, value: 0.75, min: null, max: 0.5 },
          ],
        },
        disagreements_outside_base: [{ term: "umbrella", reason: "No umbrella is visible." }],
      },
    });
  };

  async function openWithProposal() {
    let fx: Fixture | null = null;
    let pid = "";
    const { asset } = picked();
    const id = asset.asset_id;
    const r = await openAnnotate(id, { seedRemote: true }, (db) => {
      fx = seedNl(db, id);
      pid = inject(db, id, () => fx as Fixture);
    });
    const card = await screen.findByRole("region", { name: t.nlProposal.title });
    return { ...r, id, pid, fx: fx as unknown as Fixture, card };
  }

  it("卡片：提供方与模型、门槛逐项（只列未通过的）、链接与丢弃统计、与当前 NL 的差异、不在基准中的分歧", async () => {
    const { card, fx } = await openWithProposal();
    expect(card).toHaveTextContent("vision-7b");
    // 门槛逐项：只列未通过的，文字给出数值与界限
    const checks = within(card).getByRole("list", { name: t.nlProposal.gate });
    expect(
      within(checks)
        .getAllByRole("listitem")
        .map((li) => li.textContent),
    ).toEqual(["未通过：覆盖率 0.31 < 0.50", "未通过：未对齐比例 0.75 > 0.50"]);
    expect(card).toHaveTextContent("链接 1 · 丢弃 3（未对齐 2、无法解析 1）");
    // 提议的 NL 带链接高亮
    const proposed = card.querySelector("[data-proposed-nl]");
    expect(proposed?.textContent).toBe(`${t.nlProposal.proposed}：${PROPOSED}`);
    expect(
      [...(proposed?.querySelectorAll<HTMLElement>("[data-link]") ?? [])].map((el) => [
        el.textContent,
        el.dataset.origin,
      ]),
    ).toEqual([["girl", "model"]]);
    // 差异：当前 NL 的词删去、提议的词加入，读屏可以分辨
    const del = card.querySelector("del");
    const ins = card.querySelector("ins");
    expect(del).toHaveTextContent(`${t.nlProposal.removed}：`);
    expect(ins).toHaveTextContent(`${t.nlProposal.added}：`);
    // 保留与删去拼回当前 NL，保留与加入拼回提议的 NL
    let from = "";
    let to = "";
    for (const el of del?.parentElement?.children ?? []) {
      if (el.classList.contains("visually-hidden")) continue;
      const text = [...el.childNodes]
        .filter((n) => !(n instanceof HTMLElement && n.classList.contains("visually-hidden")))
        .map((n) => n.textContent)
        .join("");
      if (el.tagName !== "INS") from += text;
      if (el.tagName !== "DEL") to += text;
    }
    expect(from).toBe(fx.nl);
    expect(to).toBe(PROPOSED);
    expect(card).toHaveTextContent("umbrella");
    expect(card).toHaveTextContent("No umbrella is visible.");
  });

  it("接受：NL 与链接替换为提议的，之后再编辑；保存时带 accept", async () => {
    const { card, id, pid, db, fx } = await openWithProposal();
    const user = userEvent.setup();
    await user.click(within(card).getByRole("button", { name: t.nlProposal.accept }));
    expect(screen.queryByRole("region", { name: t.nlProposal.title })).toBeNull();
    const area = screen.getByRole("textbox", { name: t.review.nlInput }) as HTMLTextAreaElement;
    expect(area.value).toBe(PROPOSED);
    expect(mirrorLinks(area)).toEqual([["girl", "model"]]);
    await user.type(area, " Heavy rain.", {
      initialSelectionStart: PROPOSED.length,
      initialSelectionEnd: PROPOSED.length,
    });
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: new RegExp(`^${t.review.saveDraft}`) }));
    await waitFor(() => expect(commits(rec)).toHaveLength(1));
    rec.stop();
    const body = commits(rec)[0]?.body as BaselineSaveDraft;
    expect(body.content.nl).toBe(`${PROPOSED} Heavy rain.`);
    expect(body.content.nl_links).toEqual([
      { span: [2, 6], terms: [fx.tags[0]], item: null, origin: "model" },
    ]);
    const key = db.listProposals(id, ["pending", "accepted"]).find((p) => p.proposal_id === pid)
      ?.entries[0]?.key;
    expect(body.accept).toEqual([{ proposal_id: pid, keys: [key] }]);
    expect(body).not.toHaveProperty("reject");
    await waitFor(() =>
      expect(db.listProposals(id, ["accepted"]).map((p) => p.proposal_id)).toContain(pid),
    );
  });

  it("拒绝：NL 不变，卡片消失，保存时带 reject；撤销恢复卡片", async () => {
    const { card, id, pid, fx } = await openWithProposal();
    const user = userEvent.setup();
    await user.click(within(card).getByRole("button", { name: t.nlProposal.reject }));
    expect(screen.queryByRole("region", { name: t.nlProposal.title })).toBeNull();
    const area = screen.getByRole("textbox", { name: t.review.nlInput }) as HTMLTextAreaElement;
    expect(area.value).toBe(fx.nl);
    const d = draftStore.get(id);
    expect(d?.rejects.get(pid)?.size).toBe(1);
    expect(d?.accepts.size).toBe(0);
    // 撤销：卡片回来
    act(() => draftStore.update(id, undo));
    expect(await screen.findByRole("region", { name: t.nlProposal.title })).toBeInTheDocument();
    await user.click(
      within(screen.getByRole("region", { name: t.nlProposal.title })).getByRole("button", {
        name: t.nlProposal.reject,
      }),
    );
    const rec = recordRequests();
    await user.click(screen.getByRole("button", { name: new RegExp(`^${t.review.saveDraft}`) }));
    await waitFor(() => expect(commits(rec)).toHaveLength(1));
    rec.stop();
    const body = commits(rec)[0]?.body as BaselineSaveDraft;
    expect(body.reject).toEqual([{ proposal_id: pid, keys: [...(d?.rejects.get(pid) ?? [])] }]);
    expect(body).not.toHaveProperty("accept");
  });
});
