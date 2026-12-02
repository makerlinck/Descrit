// 设置 · 模型中的自动获取：运行库的来源与校验标记、获取入口、可获取的模型；必须经过的确认对话框；
// 清单项内的进度、取消、失败与重试；409；两类错误的文案；顶栏任务队列中 fetch 任务的名称与按字节的进度。
// 含延迟响应：数据加载中不能获取、确认框打开时数据正在刷新、任务事件先于 202 响应到达、请求进行中关闭确认框。
// 任务队列与任务中心中 fetch 任务的重试（409、运行库可用时不提供）。
import { act, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { delay, HttpResponse, http } from "msw";
import { describe, expect, it } from "vitest";
import { eventsSync } from "../../api/events";
import type { ApiError, FetchRequest, Job, ModelList } from "../../api/types";
import { t } from "../../i18n/zh";
import { formatBytes } from "../../lib/format";
import type { MockDb, MockDbOptions } from "../../mocks/db";
import { server } from "../../mocks/node";
import { ui } from "../../shell/uiStore";
import { recordRequests, renderApp } from "../../test/renderApp";

const VIT = "wd-vit-tagger-v3";
const VIT_NAME = "WD ViT Tagger v3";
const VIT_SIZE = 378_536_310 + 308_468;
const HF = "https://huggingface.co";
const MIRROR = "https://hf-mirror.com";
/** 刷新之后才出现的来源 */
const EXTRA = "https://models.example.org";

/** 空的数据目录（新用户）：没有运行库与模型；获取停在第一块（5%） */
const FRESH: Partial<MockDbOptions> = {
  seedJobs: false,
  modelRuntime: "runtime_missing",
  seedModels: false,
  fetchStepMs: 60_000,
};

async function openModels(
  opts: Partial<MockDbOptions> = FRESH,
  /** 打开设置之前（例如替换 handler） */
  before?: (db: MockDb) => void,
) {
  const r = renderApp("/library", opts);
  // 事件通道连上之后再操作（任务事件、settings.changed 都经由它）
  await waitFor(() => expect(eventsSync().opens).toBeGreaterThan(0));
  await act(() => eventsSync().done);
  before?.(r.db);
  act(() => ui.openSettings("models"));
  const dialog = await screen.findByRole("dialog", { name: t.settings.sections.models });
  return { ...r, dialog, user: userEvent.setup() };
}

function catalogTable(dialog: HTMLElement) {
  return within(dialog).getByRole("table", { name: t.catalog.title });
}

/** 可获取的模型中名称为 name 的行（含紧随其后的进度 / 失败行时一并返回） */
async function catalogRow(dialog: HTMLElement, name: string): Promise<HTMLElement> {
  return waitFor(() => {
    const row = within(catalogTable(dialog))
      .getAllByRole("row")
      .find((r) => r.textContent?.includes(name));
    expect(row).toBeDefined();
    return row as HTMLElement;
  });
}

/** 行的详情（进度、失败）在下一行 */
function detailOf(row: HTMLElement): HTMLElement | null {
  const next = row.nextElementSibling;
  return next instanceof HTMLElement && next.querySelector("td[colspan]") ? next : null;
}

async function openConfirm(
  user: ReturnType<typeof userEvent.setup>,
  row: HTMLElement,
  name: string,
) {
  await user.click(within(row).getByRole("button", { name: new RegExp(t.catalog.fetch) }));
  return screen.findByRole("dialog", { name: t.catalog.confirmTitle(name) });
}

function bytesProgress(done: number, total: number) {
  return t.jobs.progressBytes(formatBytes(done), formatBytes(total));
}

/** 获取停在第一块时已下载的字节数（mock 每次下载 1/20） */
const firstChunk = (size: number) => Math.min(size, Math.ceil(size / 20));

function toastTexts(): string[] {
  return screen.queryAllByRole("status").map((s) => s.textContent ?? "");
}

function sourceRadio(confirm: HTMLElement, source: string): HTMLElement {
  return within(confirm)
    .getAllByRole("radio")
    .find((r) => (r as HTMLInputElement).value === source) as HTMLElement;
}

function sourceValues(confirm: HTMLElement): string[] {
  return within(confirm)
    .getAllByRole("radio")
    .map((r) => (r as HTMLInputElement).value);
}

/**
 * 确认框打开时让清单刷新：之后的模型列表响应较慢（300 ms），VIT 的来源换成 change(原来的来源)。
 * 返回时刷新的请求已经发出
 */
async function refreshSources(db: MockDb, change: (sources: string[]) => string[]) {
  let started = 0;
  let served = 0;
  server.use(
    http.get("*/api/models", async () => {
      started += 1;
      await delay(300);
      served += 1;
      const list = db.modelList();
      return HttpResponse.json<ModelList>({
        ...list,
        catalog: list.catalog.map((c) =>
          c.item_id === VIT ? { ...c, sources: change(c.sources) } : c,
        ),
      });
    }),
  );
  act(() => {
    db.rescanModels(); // 推送 settings.changed
  });
  await waitFor(() => expect(started).toBeGreaterThan(0));
  return { served: () => served };
}

/** 点击确认，返回 POST 的请求体 */
async function confirmAndPostBody(user: ReturnType<typeof userEvent.setup>, confirm: HTMLElement) {
  const rec = recordRequests();
  await user.click(within(confirm).getByRole("button", { name: t.catalog.fetch }));
  // 请求体在请求发出之后异步解析
  const body = await waitFor(() => {
    const post = rec.requests.find((r) => r.method === "POST");
    expect(post?.body).toBeTruthy();
    return post?.body;
  });
  rec.stop();
  return body;
}

describe("确认对话框", () => {
  it("显示名称、版本、大小、license、按尝试顺序的来源（默认第一个）、安装位置与只认内置校验值；取消不发请求", async () => {
    const { dialog, user, db } = await openModels();
    const row = await catalogRow(dialog, VIT_NAME);
    // 列表：推荐标记、revision 前 7 位（完整值在提示中）、大小（精确字节数在提示中）、license、状态
    expect(within(row).getByText(t.catalog.recommended)).toBeInTheDocument();
    expect(within(row).getByText("7f6b584")).toHaveAttribute(
      "title",
      "7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f",
    );
    expect(within(row).getByText(formatBytes(VIT_SIZE))).toHaveAttribute(
      "title",
      t.catalog.bytes(VIT_SIZE),
    );
    expect(row).toHaveTextContent("apache-2.0");
    expect(row).toHaveTextContent(t.catalog.state.not_installed);

    const rec = recordRequests();
    const confirm = await openConfirm(user, row, VIT_NAME);
    expect(confirm).toHaveTextContent(VIT_NAME);
    expect(confirm).toHaveTextContent("7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f");
    expect(within(confirm).getByText(formatBytes(VIT_SIZE))).toHaveAttribute(
      "title",
      t.catalog.bytes(VIT_SIZE),
    );
    expect(confirm).toHaveTextContent("apache-2.0");
    expect(confirm).toHaveTextContent(`${db.modelsDir}/${VIT}`);
    expect(confirm).toHaveTextContent(t.catalog.checksumOnly);
    const radios = within(confirm).getAllByRole("radio");
    expect(radios.map((r) => (r as HTMLInputElement).value)).toEqual([HF, MIRROR]);
    expect(within(confirm).getByRole("radio", { name: new RegExp(HF) })).toBeChecked();
    expect(
      within(confirm)
        .getByRole("radio", { name: new RegExp(HF) })
        .closest("label"),
    ).toHaveTextContent(t.catalog.tryFirst);

    await user.click(within(confirm).getByRole("button", { name: t.common.cancel }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.catalog.confirmTitle(VIT_NAME) })).toBeNull(),
    );
    rec.stop();
    expect(rec.requests.some((r) => r.method === "POST")).toBe(false);
  });

  it("选择先试的来源后确认：请求带上所选来源，清单项内显示按字节的进度", async () => {
    const { dialog, user } = await openModels();
    const row = await catalogRow(dialog, VIT_NAME);
    const confirm = await openConfirm(user, row, VIT_NAME);
    await user.click(within(confirm).getByRole("radio", { name: new RegExp(MIRROR) }));
    // 尝试顺序随选择变化：镜像第 1，官方第 2
    expect(
      within(confirm)
        .getByRole("radio", { name: new RegExp(MIRROR) })
        .closest("label"),
    ).toHaveTextContent(`1${MIRROR}${t.catalog.tryFirst}`);
    expect(
      within(confirm)
        .getByRole("radio", { name: new RegExp(HF) })
        .closest("label"),
    ).toHaveTextContent(`2${HF}`);
    const rec = recordRequests();
    await user.click(within(confirm).getByRole("button", { name: t.catalog.fetch }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.catalog.confirmTitle(VIT_NAME) })).toBeNull(),
    );
    rec.stop();
    const posts = rec.requests.filter((r) => r.method === "POST");
    expect(posts).toHaveLength(1);
    expect(posts[0]?.path).toBe(`/api/models/catalog/${VIT}/fetch`);
    expect(posts[0]?.body).toEqual({ source: MIRROR } satisfies FetchRequest);

    const current = await catalogRow(dialog, VIT_NAME);
    await waitFor(() => expect(current).toHaveTextContent(t.catalog.state.fetching));
    const detail = detailOf(current) as HTMLElement;
    expect(
      within(detail).getByRole("progressbar", { name: t.catalog.progressLabel(VIT_NAME) }),
    ).toBeInTheDocument();
    await waitFor(() =>
      expect(detail).toHaveTextContent(bytesProgress(firstChunk(VIT_SIZE), VIT_SIZE)),
    );
    // 获取中不再提供「获取」
    expect(
      within(current).queryByRole("button", { name: t.catalog.fetchItem(VIT_NAME) }),
    ).toBeNull();
  });

  it("模型列表还没加载完时没有获取入口（延迟响应）", async () => {
    renderApp("/library", FRESH);
    let release: () => void = () => {};
    const gate = new Promise<void>((r) => {
      release = r;
    });
    server.use(
      http.get(
        "*/api/models",
        async () => {
          await gate;
          return undefined;
        },
        { once: true },
      ),
    );
    act(() => ui.openSettings("models"));
    const dialog = await screen.findByRole("dialog", { name: t.settings.sections.models });
    await delay(100);
    expect(within(dialog).queryByRole("button", { name: t.catalog.fetchRuntime })).toBeNull();
    expect(within(dialog).queryByRole("table", { name: t.catalog.title })).toBeNull();
    expect(screen.queryAllByRole("button", { name: new RegExp(t.catalog.fetch) })).toHaveLength(0);
    release();
    expect(
      await within(dialog).findByRole("button", { name: t.catalog.fetchRuntime }),
    ).toBeInTheDocument();
    expect(await catalogRow(dialog, VIT_NAME)).toBeDefined();
  });

  it("确认框打开时清单刷新（延迟响应）、没有动过默认的来源：刷新后来源顺序反转，默认的仍被选中并先试", async () => {
    const { dialog, user, db } = await openModels();
    const confirm = await openConfirm(user, await catalogRow(dialog, VIT_NAME), VIT_NAME);
    expect(sourceRadio(confirm, HF)).toBeChecked();
    // 刷新返回的来源顺序变了（服务器配置变化），且响应较慢
    const refresh = await refreshSources(db, (sources) => [...sources].reverse());
    // 刷新进行中（请求已发出、响应未到）：选择不变，确认仍可用
    expect(refresh.served()).toBe(0);
    expect(sourceRadio(confirm, HF)).toBeChecked();
    expect(within(confirm).getByRole("button", { name: t.catalog.fetch })).toBeEnabled();
    await waitFor(() => expect(refresh.served()).toBeGreaterThan(0));
    await waitFor(() => expect(sourceValues(confirm)).toEqual([MIRROR, HF]));
    // 默认值只在打开时取一次：不会换成刷新后的第一个来源
    expect(sourceRadio(confirm, HF)).toBeChecked();
    expect(sourceRadio(confirm, MIRROR)).not.toBeChecked();
    expect(sourceRadio(confirm, HF).closest("label")).toHaveTextContent(t.catalog.tryFirst);
    expect(await confirmAndPostBody(user, confirm)).toEqual({ source: HF });
  });

  it("确认框打开时清单刷新（延迟响应）、选中了镜像：刷新后镜像不在第一位，仍被选中并先试", async () => {
    const { dialog, user, db } = await openModels();
    const confirm = await openConfirm(user, await catalogRow(dialog, VIT_NAME), VIT_NAME);
    await user.click(sourceRadio(confirm, MIRROR));
    // 刷新后多了一个来源，镜像排在最后
    const refresh = await refreshSources(db, (sources) => [HF, EXTRA, ...sources.slice(1)]);
    expect(refresh.served()).toBe(0);
    expect(sourceRadio(confirm, MIRROR)).toBeChecked();
    await waitFor(() => expect(sourceValues(confirm)).toEqual([HF, EXTRA, MIRROR]));
    expect(sourceRadio(confirm, MIRROR)).toBeChecked();
    expect(sourceRadio(confirm, HF)).not.toBeChecked();
    expect(sourceRadio(confirm, MIRROR).closest("label")).toHaveTextContent(t.catalog.tryFirst);
    expect(await confirmAndPostBody(user, confirm)).toEqual({ source: MIRROR });
  });

  it("确认框打开时清单刷新为已安装（别处已获取）：确认不可用，显示当前状态", async () => {
    const { dialog, user, db } = await openModels();
    const confirm = await openConfirm(user, await catalogRow(dialog, VIT_NAME), VIT_NAME);
    expect(within(confirm).getByRole("button", { name: t.catalog.fetch })).toBeEnabled();
    server.use(
      http.get("*/api/models", async () => {
        await delay(200);
        const list = db.modelList();
        return HttpResponse.json<ModelList>({
          ...list,
          catalog: list.catalog.map((c) => (c.item_id === VIT ? { ...c, state: "installed" } : c)),
        });
      }),
    );
    act(() => {
      db.rescanModels();
    });
    await waitFor(() =>
      expect(within(confirm).getByRole("button", { name: t.catalog.fetch })).toBeDisabled(),
    );
    expect(confirm).toHaveTextContent(t.catalog.state.installed);
  });
});

describe("可访问名称", () => {
  it("表格中每一行的「获取」带上清单项的名称，不只是「获取」", async () => {
    const { dialog } = await openModels();
    await catalogRow(dialog, VIT_NAME);
    const table = catalogTable(dialog);
    for (const name of [VIT_NAME, "WD SwinV2 Tagger v3", "WD EVA02-Large Tagger v3"]) {
      const button = within(table).getByRole("button", { name: t.catalog.fetchItem(name) });
      expect(button).toHaveTextContent(t.catalog.fetch);
    }
    expect(within(table).queryAllByRole("button", { name: t.catalog.fetch })).toHaveLength(0);
  });
});

describe("任务事件先于 202 响应到达", () => {
  it("响应到达之前清单项已显示获取中与进度；较旧的 202 快照到达之后，最终仍为获取中、进度为服务端的当前值，不再提供获取，只发一次请求", async () => {
    const { dialog, user, db } = await openModels();
    let respond: () => void = () => {};
    const responded = new Promise<void>((r) => {
      respond = r;
    });
    server.use(
      http.post("*/api/models/catalog/:item_id/fetch", async ({ request, params }) => {
        const body = (await request.json()) as Record<string, unknown>;
        // 任务已创建并开始（事件已推送），响应晚到，且是开始之前的快照
        const job = db.fetchCatalogItem(String(params.item_id), body);
        await responded;
        return HttpResponse.json<Job>(
          {
            ...job,
            status: "queued",
            queue_position: 1,
            started_at: null,
            eta_seconds: null,
            progress: { ...job.progress, done: 0 },
          },
          { status: 202 },
        );
      }),
    );
    const rec = recordRequests();
    const confirm = await openConfirm(user, await catalogRow(dialog, VIT_NAME), VIT_NAME);
    await user.click(within(confirm).getByRole("button", { name: t.catalog.fetch }));

    // 响应还没到：事件已让清单项进入获取中，确认按钮不可再次提交
    const row = await catalogRow(dialog, VIT_NAME);
    await waitFor(() => expect(row).toHaveTextContent(t.catalog.state.fetching));
    await waitFor(() =>
      expect(detailOf(row)).toHaveTextContent(bytesProgress(firstChunk(VIT_SIZE), VIT_SIZE)),
    );
    expect(within(confirm).getByRole("button", { name: t.catalog.fetch })).toBeDisabled();

    respond();
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.catalog.confirmTitle(VIT_NAME) })).toBeNull(),
    );
    // 写入旧快照之后（applyJobResponse 会先写入它，再重新拉取），最终以服务端的当前状态为准
    await waitFor(() => {
      const current = within(catalogTable(dialog))
        .getAllByRole("row")
        .find((r) => r.textContent?.includes(VIT_NAME)) as HTMLElement;
      expect(current).toHaveTextContent(t.catalog.state.fetching);
      expect(detailOf(current)).toHaveTextContent(bytesProgress(firstChunk(VIT_SIZE), VIT_SIZE));
      expect(
        within(current).queryByRole("button", { name: t.catalog.fetchItem(VIT_NAME) }),
      ).toBeNull();
    });
    rec.stop();
    expect(rec.requests.filter((r) => r.method === "POST")).toHaveLength(1);
  });
});

async function startFetch(
  dialog: HTMLElement,
  user: ReturnType<typeof userEvent.setup>,
  name: string,
) {
  const confirm = await openConfirm(user, await catalogRow(dialog, name), name);
  await user.click(within(confirm).getByRole("button", { name: /获取/ }));
  await waitFor(() =>
    expect(screen.queryByRole("dialog", { name: t.catalog.confirmTitle(name) })).toBeNull(),
  );
}

describe("进度、取消、失败与重试", () => {
  it("取消：调用取消任务接口，清单项回到未安装，不显示失败", async () => {
    const { dialog, user } = await openModels();
    await startFetch(dialog, user, VIT_NAME);
    const row = await catalogRow(dialog, VIT_NAME);
    await waitFor(() => expect(detailOf(row)).not.toBeNull());
    const rec = recordRequests();
    await user.click(
      within(detailOf(row) as HTMLElement).getByRole("button", {
        name: t.catalog.cancelItem(VIT_NAME),
      }),
    );
    await waitFor(async () => {
      const current = await catalogRow(dialog, VIT_NAME);
      expect(current).toHaveTextContent(t.catalog.state.not_installed);
      expect(
        within(current).getByRole("button", { name: t.catalog.fetchItem(VIT_NAME) }),
      ).toBeEnabled();
      expect(detailOf(current)).toBeNull();
    });
    rec.stop();
    expect(
      rec.requests.some((r) => r.method === "POST" && /\/api\/jobs\/[^/]+\/cancel$/.test(r.path)),
    ).toBe(true);
    // 清单状态随任务的状态变化重新拉取
    expect(rec.requests.some((r) => r.method === "GET" && r.path === "/api/models")).toBe(true);
  });

  it("失败：checksum_mismatch 与 network_error 的文案明显不同；重试从已下载的部分续传，完成后为已安装", async () => {
    const { dialog, user, db } = await openModels({
      ...FRESH,
      fetchStepMs: 0,
      fetchFailures: { [VIT]: "checksum_mismatch", "wd-swinv2-tagger-v3": "network_error" },
    });
    await startFetch(dialog, user, VIT_NAME);
    await startFetch(dialog, user, "WD SwinV2 Tagger v3");

    const vitFailure = await waitFor(() => {
      const d = detailOf(
        within(catalogTable(dialog))
          .getAllByRole("row")
          .find((r) => r.textContent?.includes(VIT_NAME)) as HTMLElement,
      );
      expect(d).toHaveTextContent(t.errors.byCode.checksum_mismatch);
      return d as HTMLElement;
    });
    const swinFailure = await waitFor(() => {
      const d = detailOf(
        within(catalogTable(dialog))
          .getAllByRole("row")
          .find((r) => r.textContent?.includes("WD SwinV2 Tagger v3")) as HTMLElement,
      );
      expect(d).toHaveTextContent(t.errors.byCode.network_error);
      return d as HTMLElement;
    });
    expect(t.errors.byCode.checksum_mismatch).not.toBe(t.errors.byCode.network_error);
    // 校验不符：说明内容已丢弃、来源可能被篡改或损坏
    expect(t.errors.byCode.checksum_mismatch).toMatch(/丢弃/);
    expect(t.errors.byCode.checksum_mismatch).toMatch(/篡改/);
    expect(swinFailure).not.toHaveTextContent(t.errors.byCode.checksum_mismatch);
    // 失败后清单项仍为未安装；有可以续传的失败任务时只提供「重试」，不另外提供「获取」
    const vitRow = await catalogRow(dialog, VIT_NAME);
    expect(vitRow).toHaveTextContent(t.catalog.state.not_installed);
    expect(
      within(vitRow).queryByRole("button", { name: t.catalog.fetchItem(VIT_NAME) }),
    ).toBeNull();
    expect(
      within(vitFailure).getByRole("button", { name: t.catalog.retryItem(VIT_NAME) }),
    ).toBeInTheDocument();

    db.setFetchFailure(VIT, null);
    const rec = recordRequests();
    await user.click(
      within(vitFailure).getByRole("button", { name: t.catalog.retryItem(VIT_NAME) }),
    );
    await waitFor(async () => {
      const current = await catalogRow(dialog, VIT_NAME);
      expect(current).toHaveTextContent(t.catalog.state.installed);
      expect(detailOf(current)).toBeNull();
    });
    rec.stop();
    expect(
      rec.requests.some((r) => r.method === "POST" && /\/api\/jobs\/[^/]+\/retry$/.test(r.path)),
    ).toBe(true);
    // 安装后的模型出现在模型表格中
    const models = within(dialog).getByRole("table", { name: t.settings.modelsCount });
    expect(within(models).getByText(VIT_NAME)).toBeInTheDocument();
  });

  it("损坏的模型：「重新获取」，确认框说明会替换原有内容", async () => {
    const { dialog, user } = await openModels({
      ...FRESH,
      fetchStepMs: 0,
      damagedModels: ["wd-eva02-large-tagger-v3"],
    });
    const name = "WD EVA02-Large Tagger v3";
    const row = await catalogRow(dialog, name);
    expect(row).toHaveTextContent(t.catalog.state.damaged);
    const button = within(row).getByRole("button", { name: t.catalog.refetchItem(name) });
    expect(button).toHaveTextContent(t.catalog.refetch);
    expect(button).toHaveAttribute("title", t.catalog.replaces);
    await user.click(button);
    const confirm = await screen.findByRole("dialog", { name: t.catalog.confirmTitle(name) });
    expect(confirm).toHaveTextContent(t.catalog.replaces);
    await user.click(within(confirm).getByRole("button", { name: t.catalog.refetch }));
    await waitFor(async () =>
      expect(await catalogRow(dialog, name)).toHaveTextContent(t.catalog.state.installed),
    );
  });
});

describe("409", () => {
  it("已存在（手动放置）：刷新清单并提示，不报未知错误", async () => {
    // 界面上的清单还是旧的（未安装），服务端已经是 present
    const { dialog, user } = await openModels({ seedJobs: false }, (db) =>
      server.use(
        http.get(
          "*/api/models",
          () => {
            const list = db.modelList();
            return HttpResponse.json<ModelList>({
              ...list,
              catalog: list.catalog.map((c) =>
                c.item_id === VIT ? { ...c, state: "not_installed" } : c,
              ),
            });
          },
          { once: true },
        ),
      ),
    );
    const row = await catalogRow(dialog, "wd-vit-tagger-v3");
    await waitFor(() => expect(row).toHaveTextContent(t.catalog.state.not_installed));
    const rec = recordRequests();
    const confirm = await openConfirm(user, row, VIT_NAME);
    await user.click(within(confirm).getByRole("button", { name: t.catalog.fetch }));
    await waitFor(() =>
      expect(toastTexts().some((s) => s.includes(t.catalog.conflict.present))).toBe(true),
    );
    expect(toastTexts().some((s) => s.includes(t.errors.byCode.conflict))).toBe(false);
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.catalog.confirmTitle(VIT_NAME) })).toBeNull(),
    );
    await waitFor(async () =>
      expect(await catalogRow(dialog, "wd-vit-tagger-v3")).toHaveTextContent(
        t.catalog.state.present,
      ),
    );
    rec.stop();
    const post = rec.requests.findIndex((r) => r.method === "POST");
    expect(
      rec.requests.slice(post + 1).some((r) => r.method === "GET" && r.path === "/api/models"),
    ).toBe(true);
  });

  it("已有进行中的任务（details.job_id）与已安装（details.state）各有提示", async () => {
    const { dialog, user } = await openModels();
    for (const [details, text] of [
      [{ job_id: "01JOB00000000000000000000A" }, t.catalog.conflict.fetching],
      [{ state: "installed" }, t.catalog.conflict.installed],
    ] as const) {
      server.use(
        http.post(
          "*/api/models/catalog/:item_id/fetch",
          () =>
            HttpResponse.json<ApiError>(
              { error: { code: "conflict", message: "x", details } },
              { status: 409 },
            ),
          { once: true },
        ),
      );
      const confirm = await openConfirm(user, await catalogRow(dialog, VIT_NAME), VIT_NAME);
      await user.click(within(confirm).getByRole("button", { name: t.catalog.fetch }));
      await waitFor(() => expect(toastTexts().some((s) => s.includes(text))).toBe(true));
      await waitFor(() =>
        expect(screen.queryByRole("dialog", { name: t.catalog.confirmTitle(VIT_NAME) })).toBeNull(),
      );
    }
  });

  it("请求进行中关闭确认框：之后到达的 409 仍有提示，并重新拉取清单", async () => {
    const { dialog, user } = await openModels();
    let respond: () => void = () => {};
    const responded = new Promise<void>((r) => {
      respond = r;
    });
    server.use(
      http.post(
        "*/api/models/catalog/:item_id/fetch",
        async () => {
          await responded;
          return HttpResponse.json<ApiError>(
            { error: { code: "conflict", message: "x", details: { state: "present" } } },
            { status: 409 },
          );
        },
        { once: true },
      ),
    );
    const confirm = await openConfirm(user, await catalogRow(dialog, VIT_NAME), VIT_NAME);
    await user.click(within(confirm).getByRole("button", { name: t.catalog.fetch }));
    await user.click(within(confirm).getByRole("button", { name: t.common.cancel }));
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: t.catalog.confirmTitle(VIT_NAME) })).toBeNull(),
    );
    const rec = recordRequests();
    respond();
    await waitFor(() =>
      expect(toastTexts().some((s) => s.includes(t.catalog.conflict.present))).toBe(true),
    );
    await waitFor(() =>
      expect(rec.requests.some((r) => r.method === "GET" && r.path === "/api/models")).toBe(true),
    );
    rec.stop();
  });
});

const RUNTIME_NAME = "ONNX Runtime (CPU)";

/** 运行库的清单项（所在的设置行）；不显示时为 null */
function runtimeItem(dialog: HTMLElement): HTMLElement | null {
  return within(dialog).queryByText(RUNTIME_NAME)?.closest("dd") ?? null;
}

describe("重试的 409", () => {
  it("已有进行中的任务（details.job_id）与已安装（details.state）各有提示，不报未知错误，并重新拉取清单", async () => {
    const { dialog, user } = await openModels({
      ...FRESH,
      fetchStepMs: 0,
      fetchFailures: { [VIT]: "network_error" },
    });
    await startFetch(dialog, user, VIT_NAME);
    const failure = await waitFor(() => {
      const d = detailOf(
        within(catalogTable(dialog))
          .getAllByRole("row")
          .find((r) => r.textContent?.includes(VIT_NAME)) as HTMLElement,
      );
      expect(d).toHaveTextContent(t.errors.byCode.network_error);
      return d as HTMLElement;
    });
    for (const [details, text] of [
      [{ job_id: "01JOB00000000000000000000A" }, t.catalog.conflict.fetching],
      [{ state: "installed" }, t.catalog.conflict.installed],
    ] as const) {
      server.use(
        http.post(
          "*/api/jobs/:job_id/retry",
          () =>
            HttpResponse.json<ApiError>(
              { error: { code: "conflict", message: "x", details } },
              { status: 409 },
            ),
          { once: true },
        ),
      );
      const rec = recordRequests();
      await user.click(
        within(failure).getByRole("button", { name: t.catalog.retryItem(VIT_NAME) }),
      );
      await waitFor(() => expect(toastTexts().some((s) => s.includes(text))).toBe(true));
      await waitFor(() =>
        expect(rec.requests.some((r) => r.method === "GET" && r.path === "/api/models")).toBe(true),
      );
      rec.stop();
    }
    expect(toastTexts().some((s) => s.includes(t.errors.byCode.conflict))).toBe(false);
  });
});

describe("运行库", () => {
  it("用户放置的运行库（可用）、清单项未安装：显示来源、不显示已校验；运行库的清单项不显示", async () => {
    const { dialog } = await openModels({ seedJobs: false });
    await within(dialog).findByText(`${t.catalog.originLabel} · ${t.catalog.origin.data_dir}`);
    expect(within(dialog).queryByText(t.catalog.verified)).toBeNull();
    expect(within(dialog).queryByRole("button", { name: t.catalog.fetchRuntime })).toBeNull();
    expect(runtimeItem(dialog)).toBeNull();
  });

  const cases: [string, Partial<MockDbOptions>, string][] = [
    ["已安装（自动获取的运行库）", { modelRuntime: "managed" }, t.catalog.state.installed],
    // 用户放置的运行库可用，托管目录中的运行库校验不符
    ["损坏", { damagedModels: ["onnxruntime-cpu"] }, t.catalog.state.damaged],
  ];
  for (const [label, opts, state] of cases) {
    it(`运行库可用、清单项${label}：只有一行状态文字，没有获取或重新获取`, async () => {
      const { dialog } = await openModels({ seedJobs: false, ...opts });
      const item = await waitFor(() => {
        const el = runtimeItem(dialog);
        expect(el).not.toBeNull();
        return el as HTMLElement;
      });
      expect(item).toHaveTextContent(state);
      expect(within(item).queryAllByRole("button")).toHaveLength(0);
      expect(within(item).queryByRole("progressbar")).toBeNull();
    });
  }

  it("确认框打开期间运行库变为可用：确认不可用并说明原因；运行库的清单项随之不显示", async () => {
    const { dialog, user, db } = await openModels();
    await user.click(await within(dialog).findByRole("button", { name: t.catalog.fetchRuntime }));
    const confirm = await screen.findByRole("dialog", {
      name: t.catalog.confirmTitle(RUNTIME_NAME),
    });
    const button = within(confirm).getByRole("button", { name: t.catalog.fetch });
    expect(button).toBeEnabled();
    const rec = recordRequests();
    act(() => db.setRuntimeAvailable());
    await waitFor(() => expect(confirm).toHaveTextContent(t.catalog.runtimeAvailable));
    expect(button).toBeDisabled();
    await user.click(button);
    rec.stop();
    expect(rec.requests.some((r) => r.method === "POST")).toBe(false);
    await user.click(within(confirm).getByRole("button", { name: t.common.cancel }));
    expect(runtimeItem(dialog)).toBeNull();
  });

  it("获取中运行库变为可用：保留一行状态与进度（可以取消），没有获取与重试", async () => {
    const { dialog, user, db } = await openModels();
    await user.click(await within(dialog).findByRole("button", { name: t.catalog.fetchRuntime }));
    const confirm = await screen.findByRole("dialog", {
      name: t.catalog.confirmTitle(RUNTIME_NAME),
    });
    await user.click(within(confirm).getByRole("button", { name: t.catalog.fetch }));
    await within(dialog).findByRole("progressbar", { name: t.catalog.progressLabel(RUNTIME_NAME) });
    act(() => db.setRuntimeAvailable());
    await within(dialog).findByText(`${t.catalog.originLabel} · ${t.catalog.origin.data_dir}`);
    const item = runtimeItem(dialog) as HTMLElement;
    expect(item).toHaveTextContent(t.catalog.state.fetching);
    expect(
      within(item).getByRole("progressbar", { name: t.catalog.progressLabel(RUNTIME_NAME) }),
    ).toBeInTheDocument();
    expect(
      within(item)
        .getAllByRole("button")
        .map((b) => b.textContent),
    ).toEqual([t.jobs.cancel]);
  });

  it("运行库不可用：「获取 ONNX Runtime」，确认后安装到托管目录，显示来源「自动获取」与「已校验」", async () => {
    const { dialog, user, db } = await openModels({ ...FRESH, fetchStepMs: 0 });
    await user.click(await within(dialog).findByRole("button", { name: t.catalog.fetchRuntime }));
    const confirm = await screen.findByRole("dialog", {
      name: t.catalog.confirmTitle(RUNTIME_NAME),
    });
    expect(confirm).toHaveTextContent("1.32.0");
    expect(confirm).toHaveTextContent("MIT");
    expect(confirm).toHaveTextContent(db.managedRuntimePath);
    expect(within(confirm).getByRole("radio", { name: /api\.nuget\.org/ })).toBeChecked();
    await user.click(within(confirm).getByRole("button", { name: t.catalog.fetch }));
    expect(
      await within(dialog).findByText(`${t.catalog.originLabel} · ${t.catalog.origin.managed}`),
    ).toBeInTheDocument();
    expect(within(dialog).getByText(t.catalog.verified)).toBeInTheDocument();
    expect(within(dialog).getByText(t.settings.runtimeVersion("1.32.0"))).toBeInTheDocument();
    expect(within(dialog).queryByRole("button", { name: t.catalog.fetchRuntime })).toBeNull();
  });
});

describe("顶栏任务队列中的 fetch 任务", () => {
  async function openQueue(user: ReturnType<typeof userEvent.setup>) {
    await user.click(await screen.findByRole("button", { name: t.taskQueue.label }));
    return screen.findByRole("region", { name: t.taskQueue.groups.running });
  }

  it("类型「获取」、对象为清单中的名称，进度按字节", async () => {
    const { db } = renderApp("/library", FRESH);
    act(() => {
      db.fetchCatalogItem(VIT, {});
    });
    const user = userEvent.setup();
    const running = await openQueue(user);
    const row = await waitFor(() => {
      const r = within(running).getAllByRole("listitem")[0];
      expect(r).toHaveTextContent(VIT_NAME);
      return r as HTMLElement;
    });
    expect(row).toHaveTextContent(t.jobs.kind.fetch);
    expect(row).toHaveTextContent(t.jobs.resourceClass.net);
    await waitFor(() =>
      expect(row).toHaveTextContent(bytesProgress(firstChunk(VIT_SIZE), VIT_SIZE)),
    );
  });

  it("拿不到清单时显示 item_id", async () => {
    const { db } = renderApp("/library", FRESH);
    server.use(
      http.get("*/api/models", () =>
        HttpResponse.json<ApiError>(
          { error: { code: "forbidden", message: "x" } },
          { status: 403 },
        ),
      ),
    );
    act(() => {
      db.fetchCatalogItem(VIT, {});
    });
    const running = await openQueue(userEvent.setup());
    await waitFor(() => expect(within(running).getAllByRole("listitem")[0]).toHaveTextContent(VIT));
    expect(running).not.toHaveTextContent(VIT_NAME);
  });

  /** 浮层「失败」组中对象为 name 的行 */
  function failedRow(name: string): HTMLElement | undefined {
    const failed = screen.queryByRole("region", { name: t.taskQueue.groups.failed });
    return failed
      ? within(failed)
          .getAllByRole("listitem")
          .find((r) => r.textContent?.includes(name))
      : undefined;
  }

  it("重试失败的 fetch 任务时 409：按原因提示，不报未知错误，并重新拉取清单", async () => {
    const { db } = renderApp("/library", {
      ...FRESH,
      fetchStepMs: 0,
      fetchFailures: { [VIT]: "network_error" },
    });
    act(() => {
      db.fetchCatalogItem(VIT, {});
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.taskQueue.label }));
    const row = await waitFor(() => {
      const r = failedRow(VIT_NAME);
      expect(r).toBeDefined();
      return r as HTMLElement;
    });
    server.use(
      http.post(
        "*/api/jobs/:job_id/retry",
        () =>
          HttpResponse.json<ApiError>(
            {
              error: {
                code: "conflict",
                message: "x",
                details: { job_id: "01JOB00000000000000000000A" },
              },
            },
            { status: 409 },
          ),
        { once: true },
      ),
    );
    const rec = recordRequests();
    await user.click(within(row).getByRole("button", { name: t.taskQueue.retryJob }));
    await waitFor(() =>
      expect(toastTexts().some((s) => s.includes(t.catalog.conflict.fetching))).toBe(true),
    );
    expect(toastTexts().some((s) => s.includes(t.errors.byCode.conflict))).toBe(false);
    await waitFor(() =>
      expect(rec.requests.some((r) => r.method === "GET" && r.path === "/api/models")).toBe(true),
    );
    rec.stop();
  });

  it("运行库变为可用之后，运行库的失败任务不提供重试；模型的失败任务照常提供", async () => {
    const { db } = renderApp("/library", {
      ...FRESH,
      fetchStepMs: 0,
      fetchFailures: { "onnxruntime-cpu": "network_error", [VIT]: "network_error" },
    });
    act(() => {
      db.fetchCatalogItem("onnxruntime-cpu", {});
      db.fetchCatalogItem(VIT, {});
    });
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: t.taskQueue.label }));
    const retryOf = (name: string) =>
      within(failedRow(name) as HTMLElement).queryByRole("button", {
        name: t.taskQueue.retryJob,
      });
    await waitFor(() => {
      expect(failedRow(RUNTIME_NAME)).toBeDefined();
      expect(failedRow(VIT_NAME)).toBeDefined();
    });
    expect(retryOf(RUNTIME_NAME)).not.toBeNull();
    act(() => db.setRuntimeAvailable());
    await waitFor(() => expect(retryOf(RUNTIME_NAME)).toBeNull());
    expect(retryOf(VIT_NAME)).not.toBeNull();
  });

  it("结束时的轻提示用清单中的名称", async () => {
    const { dialog, user } = await openModels({ ...FRESH, fetchStepMs: 0 });
    await startFetch(dialog, user, VIT_NAME);
    await waitFor(() =>
      expect(
        toastTexts().some((s) =>
          s.includes(t.jobs.toastDone(`${t.jobs.kind.fetch} · ${VIT_NAME}`)),
        ),
      ).toBe(true),
    );
  });
});

describe("任务中心中的 fetch 任务", () => {
  it("重试时 409：按原因提示，不报未知错误，并重新拉取清单", async () => {
    const { db, router } = renderApp("/library", {
      ...FRESH,
      fetchStepMs: 0,
      fetchFailures: { [VIT]: "network_error" },
    });
    let jobId = "";
    act(() => {
      jobId = db.fetchCatalogItem(VIT, {}).job_id;
    });
    await waitFor(() => expect(db.getJob(jobId).status).toBe("failed"));
    await act(() => router.navigate("/jobs"));
    const user = userEvent.setup();
    const retry = await waitFor(() => {
      const row = screen.queryAllByRole("row").find((r) => within(r).queryByText(VIT_NAME));
      expect(row).toBeDefined();
      return within(row as HTMLElement).getByRole("button", { name: t.taskQueue.retryJob });
    });
    server.use(
      http.post(
        "*/api/jobs/:job_id/retry",
        () =>
          HttpResponse.json<ApiError>(
            { error: { code: "conflict", message: "x", details: { state: "installed" } } },
            { status: 409 },
          ),
        { once: true },
      ),
    );
    const rec = recordRequests();
    await user.click(retry);
    await waitFor(() =>
      expect(toastTexts().some((s) => s.includes(t.catalog.conflict.installed))).toBe(true),
    );
    expect(toastTexts().some((s) => s.includes(t.errors.byCode.conflict))).toBe(false);
    await waitFor(() =>
      expect(rec.requests.some((r) => r.method === "GET" && r.path === "/api/models")).toBe(true),
    );
    rec.stop();
  });
});
