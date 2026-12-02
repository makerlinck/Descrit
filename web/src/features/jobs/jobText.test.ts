// 任务的显示文字中与 fetch 任务有关的部分：按字节的进度、结果摘要、对象（清单中的名称）与速率；
// 失败对应的设置分区。
import { describe, expect, it } from "vitest";
import type { Job, JobError } from "../../api/types";
import { t } from "../../i18n/zh";
import { formatBytes } from "../../lib/format";
import {
  errorSettingsSection,
  fetchRate,
  jobLabel,
  jobProgressText,
  jobResultText,
  jobSubject,
} from "./jobText";

function fetchJob(patch: Partial<Job> = {}): Job {
  return {
    job_id: "01JOB0000000000000000FETCH",
    kind: "fetch",
    subject: "wd-vit-tagger-v3",
    status: "running",
    resource_class: "net",
    progress: { done: 100 * 1024 * 1024, failed: 0, skipped: 0, total: 400 * 1024 * 1024 },
    queue_position: null,
    eta_seconds: 30,
    error: null,
    first_item_error: null,
    result: null,
    created_at: "2026-12-02T10:00:00Z",
    started_at: "2026-12-02T10:00:00Z",
    finished_at: null,
    retryable: false,
    ...patch,
  };
}

describe("fetch 任务的显示文字", () => {
  it("进度按字节；其它任务按项数", () => {
    expect(jobProgressText(fetchJob())).toBe(t.jobs.progressBytes("100 MB", "400 MB"));
    expect(
      jobProgressText(
        fetchJob({ kind: "import", progress: { done: 3, failed: 1, skipped: 0, total: 10 } }),
      ),
    ).toBe(t.jobs.progress(4, 10));
  });

  it("对象：有清单中的名称时显示名称，否则显示 item_id", () => {
    expect(jobSubject(fetchJob(), "WD ViT Tagger v3")).toBe("WD ViT Tagger v3");
    expect(jobSubject(fetchJob(), null)).toBe("wd-vit-tagger-v3");
    expect(jobLabel(fetchJob(), "WD ViT Tagger v3")).toBe(
      `${t.jobs.kind.fetch} · WD ViT Tagger v3`,
    );
    // 名称只用于 fetch 任务
    expect(jobSubject(fetchJob({ kind: "annotate" }), "WD ViT Tagger v3")).toBe("wd-vit-tagger-v3");
  });

  it("结果摘要：revision 取前 7 位、本次下载的字节数；失败时为错误文案", () => {
    const done = fetchJob({
      status: "done",
      result: {
        kind: "fetch",
        item_id: "wd-vit-tagger-v3",
        version: "7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f",
        source: "https://huggingface.co",
        downloaded: 378_844_778,
        path: "/srv/descrit/data/models/wd-vit-tagger-v3",
      },
    });
    expect(jobResultText(done)).toBe(t.jobs.fetchResult("7f6b584", formatBytes(378_844_778)));
    const runtime = fetchJob({
      status: "done",
      result: {
        kind: "fetch",
        item_id: "onnxruntime-cpu",
        version: "1.32.0",
        source: "https://api.nuget.org/v3-flatcontainer",
        downloaded: 0,
        path: "/x",
      },
    });
    expect(jobResultText(runtime)).toBe(t.jobs.fetchResult("1.32.0", formatBytes(0)));
    const failed = fetchJob({
      status: "failed",
      error: { code: "checksum_mismatch", message: "x" },
    });
    expect(jobResultText(failed)).toBe(t.errors.byCode.checksum_mismatch);
  });

  it("速率由剩余字节数与预计剩余时间推算", () => {
    expect(fetchRate(fetchJob())).toBe((300 * 1024 * 1024) / 30);
    expect(fetchRate(fetchJob({ eta_seconds: null }))).toBeNull();
    expect(fetchRate(fetchJob({ eta_seconds: 0 }))).toBeNull();
    expect(fetchRate(fetchJob({ kind: "import" }))).toBeNull();
  });
});

describe("失败对应的设置分区", () => {
  const job = fetchJob({
    kind: "annotate",
    subject: "wd-vit-tagger-v3, region:locate-local, llm:vlm-local/vision-7b",
  });
  const section = (code: JobError["code"], provider?: string) =>
    errorSettingsSection(job, { code, message: "", ...(provider ? { provider } : {}) });

  it("远程提供方的错误按其中的 provider（含 provider_refused），不按任务对象推断", () => {
    expect(section("provider_output_invalid", "region:locate-local")).toBe("regions");
    expect(section("provider_refused", "region:locate-local")).toBe("regions");
    expect(section("provider_refused", "llm:vlm-local/vision-7b")).toBe("llm");
    expect(section("llm_unavailable", "llm:vlm-local/vision-7b")).toBe("llm");
    expect(section("region_unavailable", "region:locate-local")).toBe("regions");
  });

  it("没有 provider 时按错误码与任务对象推断；其它错误没有分区", () => {
    expect(section("llm_unavailable")).toBe("llm");
    expect(section("region_unavailable")).toBe("regions");
    expect(section("provider_output_invalid")).toBe("llm");
    expect(
      errorSettingsSection(fetchJob({ kind: "annotate", subject: "region:locate-local" }), {
        code: "provider_refused",
        message: "",
      }),
    ).toBe("regions");
    expect(
      errorSettingsSection(fetchJob({ kind: "annotate", subject: "wd-vit-tagger-v3" }), {
        code: "provider_refused",
        message: "",
      }),
    ).toBeNull();
    expect(section("model_unavailable")).toBe("models");
    expect(section("internal")).toBeNull();
    expect(errorSettingsSection(job, null)).toBeNull();
  });
});
