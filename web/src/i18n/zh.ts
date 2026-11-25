// 界面文案（中文）。组件中不写字面量文案，一律从这里取（CONTRIBUTING 规则 5）。
// 只放数据标签、状态名与操作名，不写解释交互方式或含义的句子（docs/07 §1）。
import type {
  AssetOrigin,
  AssetSort,
  ErrorCode,
  JobItemStatus,
  JobKind,
  JobStatus,
  ResourceClass,
  ReviewState,
} from "../api/types";
import { formatCount } from "../lib/format";
import type { JobGroupKey } from "../lib/jobGroups";
import type { ThemePreference } from "../lib/theme";

const n = formatCount;

export const zh = {
  app: {
    name: "Descrit",
  },

  common: {
    cancel: "取消",
    close: "关闭",
    rename: "重命名",
    delete: "删除",
    none: "—",
  },

  errors: {
    byCode: {
      unauthorized: "未登录或 token 无效",
      forbidden: "不允许的操作",
      path_not_allowed: "路径不在导入根目录内",
      not_found: "对象不存在",
      invalid_request: "请求无效",
      conflict: "与当前状态冲突",
      payload_too_large: "请求体过大",
      unsupported_media: "不支持的格式",
      media_too_large: "图片过大",
      internal: "服务器错误",
      network: "无法连接服务器",
    } satisfies Record<ErrorCode | "network", string>,
  },

  auth: {
    title: "解锁",
    tokenLabel: "访问 token",
    submit: "解锁",
    invalid: "token 无效",
  },

  shell: {
    logoMenu: "Descrit 菜单",
    menuImport: "导入…",
    menuExport: "导出基准包…",
    menuJobs: "任务中心",
    menuSettings: "设置",
    menuAbout: "关于",
    localLibrary: "本地库",
    version: (v: string) => `Descrit ${v}`,
    jobsStatus: (running: number, failed: number) =>
      [running > 0 ? `${n(running)} 处理中` : null, failed > 0 ? `${n(failed)} 失败` : null]
        .filter(Boolean)
        .join(" · "),
    searchPlaceholder: "搜索资源…",
    searchLabel: "搜索资源",
    issues: (count: number) => `${n(count)} 个问题`,
    breadcrumbLabel: "位置",
    navLabel: "导航",
    nav: {
      library: "资源库",
    },
  },

  taskQueue: {
    label: "任务队列",
    title: "任务队列",
    running: (count: number) => `${n(count)} 处理中`,
    summary: (running: number, queued: number, failed: number) =>
      [`${n(running)} 处理中`, `${n(queued)} 已提交`, `${n(failed)} 失败`].join(" · "),
    groups: {
      running: "处理中",
      queued: "已提交",
      failed: "失败",
      processed: "已处理",
    } satisfies Record<JobGroupKey, string>,
    clear: "清除",
    retryFailed: "重试失败项",
    retryJob: "重试",
    remove: "移除",
    viewItems: "查看日志",
    viewResult: "查看结果",
    openCenter: "打开任务中心",
    queuePosition: (pos: number) => `排队第 ${n(pos)} 位`,
    awaitingUpload: "等待上传完成",
    eta: (text: string) => `预计剩余 ${text}`,
    failedSummary: (done: number, failed: number) => `已完成 ${n(done)} 成功 · ${n(failed)} 失败`,
    moreItems: (count: number) => `等 ${n(count)} 项`,
    empty: "无任务",
  },

  duration: {
    h: (v: number) => `${v} 小时`,
    m: (v: number) => `${v} 分钟`,
    s: (v: number) => `${v} 秒`,
    short: (h: number, m: number, s: number) =>
      h > 0 ? `${h}h ${m}m` : m > 0 ? `${m}m ${s}s` : `${s}s`,
  },

  jobs: {
    kind: {
      import: "导入",
      trash_purge: "清空回收站",
    } satisfies Record<JobKind, string>,
    uploadSubject: (count: number | null) =>
      count === null ? "上传" : `上传 · ${n(count)} 个文件`,
    status: {
      queued: "已提交",
      running: "处理中",
      done: "完成",
      failed: "失败",
      cancelled: "已取消",
    } satisfies Record<JobStatus, string>,
    resourceClass: {
      cpu: "CPU",
      gpu: "GPU",
      net: "网络",
      llm: "LLM",
    } satisfies Record<ResourceClass, string>,
    itemStatus: {
      pending: "待处理",
      done: "完成",
      failed: "失败",
      skipped: "跳过",
    } satisfies Record<JobItemStatus, string>,
    importResult: (added: number, duplicates: number, failed: number) =>
      [`新增 ${n(added)}`, `重复 ${n(duplicates)}`, failed > 0 ? `失败 ${n(failed)}` : null]
        .filter(Boolean)
        .join(" · "),
    purgeResult: (purged: number) => `删除 ${n(purged)}`,
    progress: (handled: number, total: number | null) =>
      total === null ? `${n(handled)} / ?` : `${n(handled)} / ${n(total)}`,
    centerTitle: "任务中心",
    filterAll: "全部",
    filterStatus: "状态",
    filterKind: "类型",
    columns: {
      task: "任务",
      status: "状态",
      progress: "进度",
      resource: "资源类",
      duration: "耗时",
      created: "创建",
    },
    cancel: "取消",
    items: "逐项状态",
    itemColumns: {
      label: "项",
      status: "状态",
      error: "错误",
      asset: "资源",
    },
    loadMore: "加载更多",
    openAsset: "打开",
    error: "错误",
    result: "结果",
    toastDone: (kind: string) => `${kind} 完成`,
    toastFailed: (kind: string) => `${kind} 失败`,
    toastCancelled: (kind: string) => `${kind} 已取消`,
  },

  library: {
    title: "资源库",
    quickFilters: "快捷筛选",
    allAssets: "全部资源",
    manualCollections: "手动集合",
    smartCollections: "智能集合",
    trash: "回收站",
    newCollection: "新建集合",
    newChildCollection: "新建子集合",
    newSmartCollection: "保存当前筛选为智能集合",
    updateSmartFilter: "用当前筛选更新",
    moveToRoot: "移到根级",
    deleteCollection: "删除集合",
    deleteCollectionConfirm: (name: string, children: number) =>
      children > 0 ? `删除「${name}」及 ${n(children)} 个子集合` : `删除「${name}」`,
    collectionNameLabel: "集合名称",
    collectionActions: "集合操作",
    defaultCollectionName: "新集合",
    defaultSmartName: "新智能集合",
    reviewState: {
      empty: "empty",
      draft: "draft",
      derived: "derived",
      sampled: "sampled",
      verified: "verified",
    } satisfies Record<ReviewState, string>,
    origin: {
      imported: "导入",
      derived: "派生",
    } satisfies Record<AssetOrigin, string>,
    filters: {
      state: "状态",
      format: "格式",
      origin: "来源",
      imported: "导入时间",
      size: "尺寸",
      minWidth: "最小宽度",
      minHeight: "最小高度",
      after: "起",
      before: "止",
      clear: "清除筛选",
      reset: "清除",
      last24h: "24 小时内",
      last7d: "7 天内",
      last30d: "30 天内",
      text: "全文",
      more: (count: number) => `+${count}`,
      minSize: (w: number | null, h: number | null) => `≥ ${w ?? "·"} × ${h ?? "·"}`,
    },
    sortLabel: "排序",
    sort: {
      imported_desc: "导入时间 ↓",
      imported_asc: "导入时间 ↑",
      title_asc: "标题 A→Z",
      title_desc: "标题 Z→A",
      size_desc: "文件大小 ↓",
      size_asc: "文件大小 ↑",
      pixels_desc: "像素数 ↓",
      pixels_asc: "像素数 ↑",
    } satisfies Record<AssetSort, string>,
    thumbSize: "缩略图尺寸",
    count: (count: number) => `${n(count)} 项`,
    empty: "0 项",
    gridLabel: "资源网格",
    revision: (r: number) => `r${r}`,
    derivedBadge: "派生",
    issueDot: (count: number) => `${n(count)} 个问题`,
    emptyTrash: "清空回收站",
    emptyTrashConfirmTitle: "清空回收站",
    emptyTrashConfirm: (count: number) => `永久删除 ${n(count)} 项`,
  },

  selection: {
    selected: (count: number) => `已选 ${n(count)} 项`,
    ofTotal: (total: number) => `/ ${n(total)}`,
    fromFilter: (total: number) => `来自 ${n(total)} 项筛选结果`,
    selectAll: "全选",
    clear: "取消",
    clearSelection: "取消选择",
    addToCollection: "加入集合",
    removeFromCollection: "移出当前集合",
    moveToTrash: "移入回收站",
    restore: "恢复",
    selectedItems: "选中项",
    batchLabel: "批量操作",
    countResult: {
      added: (count: number) => `已加入 ${n(count)} 项`,
      removed: (count: number) => `已移出 ${n(count)} 项`,
      trashed: (count: number) => `已移入回收站 ${n(count)} 项`,
      restored: (count: number) => `已恢复 ${n(count)} 项`,
    },
  },

  inspector: {
    label: "检查器",
    file: "文件",
    hash: "哈希",
    format: "格式",
    dimensions: "尺寸",
    size: "大小",
    imported: "导入",
    trashed: "移入回收站",
    origin: "来源",
    sources: "来源",
    collections: "所属集合",
    title: "标题",
    editTitle: "修改标题",
    noCollections: "—",
  },

  source: {
    importer: {
      "builtin:local": "本地导入",
      "builtin:upload": "上传",
    } as Record<string, string>,
  },

  preview: {
    label: "快速预览",
  },

  viewer: {
    back: "返回",
    tools: {
      pan: "平移",
      zoom: "缩放",
      fit: "适应窗口",
      actual: "1:1",
    },
    fit: "适应",
    queue: "队列",
    position: (index: number, total: number) => `${n(index)} / ${n(total)}`,
    filmstripLabel: "胶片条",
    fileSection: "文件",
    sourcesSection: "来源",
    collectionsSection: "所属",
    notFound: "资源不存在",
  },

  import: {
    title: "导入",
    upload: "上传",
    uploadFiles: "文件…",
    uploadFolder: "文件夹…",
    serverPath: "服务器目录",
    localPath: "本地路径",
    root: "导入根目录",
    subPath: "子路径",
    recursive: "包含子目录",
    targetCollection: "导入到集合",
    noCollection: "不加入集合",
    start: "开始导入",
    selectedFiles: (count: number, bytes: string) => `${n(count)} 个文件 · ${bytes}`,
    batches: (count: number) => `${n(count)} 批`,
    oversized: "未上传",
    oversizedItem: (name: string, size: string) => `${name} · ${size}`,
    uploading: "上传中",
    uploaded: (done: string, total: string) => `${done} / ${total}`,
    filesUploaded: (done: number, total: number) => `${n(done)} / ${n(total)} 个文件`,
    processing: "处理中",
    result: "结果",
    added: "新增",
    duplicates: "重复",
    failed: "失败",
    notUploaded: "未上传",
    failedItems: "失败项",
    openJob: "在任务中心查看",
    clearFiles: "清空",
    removeFile: "移除",
    newImport: "继续导入",
    dropTarget: "导入",
  },

  settings: {
    title: "设置",
    sections: {
      appearance: "外观",
      about: "关于",
    },
    theme: "主题",
    themes: {
      dark: "深色",
      light: "浅色",
      system: "跟随系统",
    } satisfies Record<ThemePreference, string>,
    version: "版本",
    mode: "运行形态",
    modes: {
      server: "服务器",
      desktop: "桌面",
    } satisfies Record<"server" | "desktop", string>,
    libraryPath: "数据目录",
    license: "许可",
    copy: "复制",
    copied: "已复制",
  },

  toast: {
    dismiss: "关闭",
  },
};

export const t = zh;
