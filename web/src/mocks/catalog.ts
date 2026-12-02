// mock 后端的内置清单：运行库与三个 WD14 模型（版本、revision、大小与上游相同，见契约 CatalogItem）。
// 来源为官方加一个镜像，便于在界面中演示「先试哪一个」。
import type { CatalogItem, CatalogItemId, ErrorCode } from "../api/types";

export interface CatalogFile {
  name: string;
  size: number;
}

export interface CatalogEntry {
  item: Omit<CatalogItem, "state" | "job_id" | "destination">;
  /** 要下载的文件（任务项）；大小之和等于 item.size */
  files: CatalogFile[];
}

const TAGS: CatalogFile = { name: "selected_tags.csv", size: 308_468 };

function model(
  id: string,
  name: string,
  revision: string,
  modelSize: number,
  recommended: boolean,
): CatalogEntry {
  return {
    item: {
      item_id: id,
      kind: "model",
      name,
      version: revision,
      size: modelSize + TAGS.size,
      license: "apache-2.0",
      homepage: `https://huggingface.co/SmilingWolf/${id}`,
      sources: ["https://huggingface.co", "https://hf-mirror.com"],
      recommended,
    },
    files: [{ name: "model.onnx", size: modelSize }, TAGS],
  };
}

export const RUNTIME_ITEM_ID = "onnxruntime-cpu";
export const RUNTIME_VERSION = "1.32.0";

export const CATALOG: readonly CatalogEntry[] = [
  {
    item: {
      item_id: RUNTIME_ITEM_ID,
      kind: "runtime",
      name: "ONNX Runtime (CPU)",
      version: RUNTIME_VERSION,
      size: 184_391_411,
      license: "MIT",
      homepage: "https://www.nuget.org/packages/Microsoft.ML.OnnxRuntime/1.32.0",
      sources: ["https://api.nuget.org/v3-flatcontainer"],
      recommended: true,
    },
    files: [{ name: "microsoft.ml.onnxruntime.1.32.0.nupkg", size: 184_391_411 }],
  },
  model(
    "wd-vit-tagger-v3",
    "WD ViT Tagger v3",
    "7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f",
    378_536_310,
    true,
  ),
  model(
    "wd-swinv2-tagger-v3",
    "WD SwinV2 Tagger v3",
    "627aef95638667ddcaa3ac8ae625e88ea5b02f51",
    467_460_978,
    false,
  ),
  model(
    "wd-eva02-large-tagger-v3",
    "WD EVA02-Large Tagger v3",
    "b25b82a03f7282e41aa2f257a52c7583b710bd1c",
    1_260_435_999,
    false,
  ),
];

export function catalogEntry(id: CatalogItemId): CatalogEntry | undefined {
  return CATALOG.find((e) => e.item.item_id === id);
}

/** 模拟的下载失败（所有来源都失败时任务的错误码） */
export type FetchFailure = Extract<ErrorCode, "network_error" | "checksum_mismatch" | "internal">;
