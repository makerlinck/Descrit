// 上传分批（plan §4.3 导入面板；契约 Meta.limits.max_upload_batch_bytes）。
//
// max_upload_batch_bytes 是单次 files 请求的请求体上限。multipart 除文件内容外还有分隔线与
// 每个部分的头，这里按保守的估计计入，保证每批的请求体不超过上限。
// 单个文件放不进任何一批时，不上传，列为「未上传」。

export interface UploadEntry {
  file: File;
  /** 作为 multipart filename 的名称：单个文件为文件名，文件夹上传时为相对路径 */
  path: string;
}

/** 每个请求固定的开销：结尾分隔线等 */
export const BATCH_OVERHEAD_BYTES = 512;
/** 每个文件部分的固定开销：分隔线、Content-Disposition 与 Content-Type 头 */
export const PART_OVERHEAD_BYTES = 256;

const encoder = new TextEncoder();

export function partBytes(entry: UploadEntry): number {
  return entry.file.size + PART_OVERHEAD_BYTES + encoder.encode(entry.path).length;
}

export interface UploadPlan {
  batches: UploadEntry[][];
  /** 超过单批上限、无法上传的文件 */
  oversized: UploadEntry[];
  /** 将要上传的文件内容总字节数（不含开销） */
  totalBytes: number;
  fileCount: number;
}

/**
 * 按顺序装批：当前批放不下下一个文件时开始新的一批。保持原有顺序，便于显示进度。
 */
export function planUploadBatches(
  entries: readonly UploadEntry[],
  maxBatchBytes: number,
): UploadPlan {
  const batches: UploadEntry[][] = [];
  const oversized: UploadEntry[] = [];
  let current: UploadEntry[] = [];
  let currentBytes = BATCH_OVERHEAD_BYTES;
  let totalBytes = 0;
  let fileCount = 0;
  for (const entry of entries) {
    const size = partBytes(entry);
    if (BATCH_OVERHEAD_BYTES + size > maxBatchBytes) {
      oversized.push(entry);
      continue;
    }
    if (current.length > 0 && currentBytes + size > maxBatchBytes) {
      batches.push(current);
      current = [];
      currentBytes = BATCH_OVERHEAD_BYTES;
    }
    current.push(entry);
    currentBytes += size;
    totalBytes += entry.file.size;
    fileCount += 1;
  }
  if (current.length > 0) batches.push(current);
  return { batches, oversized, totalBytes, fileCount };
}

/** 条目的标识：相对路径、大小与修改时间都相同才视为同一个文件 */
export function uploadEntryKey(e: UploadEntry): string {
  return `${e.path}\u0000${e.file.size}\u0000${e.file.lastModified}`;
}

/**
 * 合并多次选择或拖入的文件，保持顺序。只去掉完全相同的文件（同名、同大小、同修改时间），
 * 不同目录中的同名文件各自保留。
 */
export function mergeUploadEntries(
  prev: readonly UploadEntry[],
  next: readonly UploadEntry[],
): UploadEntry[] {
  const seen = new Set(prev.map(uploadEntryKey));
  const out = prev.slice();
  for (const e of next) {
    const key = uploadEntryKey(e);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(e);
  }
  return out;
}

/** 从 <input type=file webkitdirectory> 或普通文件选择得到上传条目 */
export function entriesFromFileList(files: Iterable<File>): UploadEntry[] {
  const out: UploadEntry[] = [];
  for (const file of files) {
    const rel = (file as File & { webkitRelativePath?: string }).webkitRelativePath;
    out.push({ file, path: rel && rel.length > 0 ? rel : file.name });
  }
  return out;
}

// ---------- 拖放：遍历文件夹 ----------

interface FsEntry {
  isFile: boolean;
  isDirectory: boolean;
  name: string;
  fullPath: string;
}
interface FsFileEntry extends FsEntry {
  file(success: (f: File) => void, error?: (e: unknown) => void): void;
}
interface FsDirectoryEntry extends FsEntry {
  createReader(): {
    readEntries(success: (entries: FsEntry[]) => void, error?: (e: unknown) => void): void;
  };
}

function readAll(dir: FsDirectoryEntry): Promise<FsEntry[]> {
  const reader = dir.createReader();
  const all: FsEntry[] = [];
  return new Promise((resolve, reject) => {
    const next = () =>
      reader.readEntries((batch) => {
        if (batch.length === 0) resolve(all);
        else {
          all.push(...batch);
          next();
        }
      }, reject);
    next();
  });
}

async function walk(entry: FsEntry, out: UploadEntry[]): Promise<void> {
  if (entry.isFile) {
    const file = await new Promise<File>((resolve, reject) =>
      (entry as FsFileEntry).file(resolve, reject),
    );
    out.push({ file, path: entry.fullPath.replace(/^\/+/, "") || file.name });
  } else if (entry.isDirectory) {
    for (const child of await readAll(entry as FsDirectoryEntry)) {
      await walk(child, out);
    }
  }
}

/** 从拖放的 DataTransfer 读取文件，文件夹按相对路径展开 */
export async function entriesFromDataTransfer(dt: DataTransfer): Promise<UploadEntry[]> {
  const out: UploadEntry[] = [];
  const roots: FsEntry[] = [];
  const plain: File[] = [];
  for (const item of Array.from(dt.items)) {
    if (item.kind !== "file") continue;
    const getEntry = (item as DataTransferItem & { webkitGetAsEntry?: () => FsEntry | null })
      .webkitGetAsEntry;
    const entry = getEntry ? getEntry.call(item) : null;
    if (entry) roots.push(entry);
    else {
      const f = item.getAsFile();
      if (f) plain.push(f);
    }
  }
  for (const root of roots) await walk(root, out);
  out.push(...entriesFromFileList(plain));
  return out;
}
