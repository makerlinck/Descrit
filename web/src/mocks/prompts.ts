// mock 后端的提示词预设：每种用途一个内置预设（只读，正文来自程序），用户预设的版本从 1 起递增、不可变。
// 正文的 SHA-256 在 mock 中用确定性的哈希代替（同一正文得到同一个值）。
import type {
  PromptPreset,
  PromptPresetSummary,
  PromptPurpose,
  PromptPurposeInfo,
  PromptRef,
  PromptVersion,
} from "../api/types";
import { trimWhiteSpace } from "../lib/prompts";
import { MockHttpError } from "./errors";
import { fakeSha256, hash32, isoSeconds, ulid } from "./prng";

export const DESCRIPTION_PURPOSE: PromptPurpose = "acquire.description";
export const DESCRIPTION_BUILTIN = "builtin:acquire.description";
export const DESCRIPTION_PROMPT_VERSION = "desc.v2";
export const BUILTIN_NAME = "默认";

/** 内置预设的正文（system 消息中输出约定之前的部分） */
export const BUILTIN_DESCRIPTION_BODY = [
  "You write descriptions of images for an image dataset.",
  "Describe objectively what is visible in the image, in English, in 1 to 4 sentences and at most 120 words.",
  "Do not guess the artist, the source or the title of the work.",
  'After "References:" the user gives JSON with reference terms and regions found in the image by other tools.',
  'A term has a "name" and a "wording". A region has an "id", a "label", the "terms" it shows and a "box" [x0, y0, x1, y1] on a 0-1000 scale of the image width and height.',
  "When you mention what a reference term refers to, use its wording.",
  "Mention only what you can see; a reference does not have to be mentioned.",
].join("\n");

/** 输出约定：Descrit 固定附加在正文与一个换行之后 */
export const DESCRIPTION_OUTPUT_CONTRACT = [
  'For every phrase of your description that expresses reference terms or a region, add a link: "text" is the phrase copied exactly from "nl", "terms" are the names of the terms it expresses, "region" is the region id or null.',
  'If a reference term clearly contradicts the image, add it to "disagreements" with a one-sentence reason.',
  "Reply with only this JSON object and nothing else:",
  '{"nl": "<description>", "links": [{"text": "<phrase>", "terms": ["<name>"], "region": null}], "disagreements": [{"term": "<name>", "reason": "<reason>"}]}',
].join("\n");

const PURPOSES: readonly PromptPurpose[] = [DESCRIPTION_PURPOSE];
const ID = /^(builtin:[a-z][a-z0-9._]*|[0-9A-HJKMNP-TV-Z]{26})$/;
const BODY_MAX = 8000;
const NAME_MAX = 64;

interface VersionRow {
  n: number;
  body: string;
  sha256: string;
  createdAt: number;
}

interface PresetRow {
  id: string;
  purpose: PromptPurpose;
  name: string;
  /** 按版本号升序 */
  versions: VersionRow[];
  createdAt: number;
  updatedAt: number;
}

/** 一次画面描述解析出的提示词 */
export interface ResolvedPrompt {
  preset: string;
  version: number;
  body: string;
  sha256: string;
  promptVersion: string;
}

export function bodySha256(body: string): string {
  return fakeSha256(hash32(body) ^ hash32(`${body.length}|${body}`));
}

function bad(path: string, message = `invalid ${path}`): MockHttpError {
  return new MockHttpError(400, "invalid_request", message, { path });
}

function codePoints(s: string): number {
  return [...s].length;
}

function isControl(c: number): boolean {
  return c < 0x20 || (c >= 0x7f && c <= 0x9f);
}

/** 正文的规范化与校验（契约 PromptBody）；消息说明原因（面向开发者，界面在不能自行判断时显示） */
export function normalizeBody(raw: unknown, path = "body"): string {
  if (typeof raw !== "string") throw bad(path);
  const v = trimWhiteSpace(raw.replace(/\r\n?/g, "\n"));
  if (v.length === 0) throw bad(path, `${path} is empty after trimming`);
  if (codePoints(v) > BODY_MAX) throw bad(path, `${path} exceeds ${BODY_MAX} characters`);
  for (let i = 0; i < v.length; i++) {
    const c = v.charCodeAt(i);
    if (c !== 0x0a && c !== 0x09 && isControl(c)) {
      throw bad(path, `${path} contains control character U+${c.toString(16).padStart(4, "0")}`);
    }
  }
  return v;
}

/** 名称的规范化与校验（契约 PromptPresetName） */
export function normalizeName(raw: unknown, path = "name"): string {
  if (typeof raw !== "string") throw bad(path);
  const v = trimWhiteSpace(raw);
  if (v.length === 0 || codePoints(v) > NAME_MAX) throw bad(path);
  for (let i = 0; i < v.length; i++) if (isControl(v.charCodeAt(i))) throw bad(path);
  return v;
}

function onlyKeys(body: Record<string, unknown>, keys: readonly string[]) {
  for (const k of Object.keys(body)) if (!keys.includes(k)) throw bad(k, `unknown field ${k}`);
}

export class PromptStore {
  private presets = new Map<string, PresetRow>();

  constructor(
    private readonly emit: () => void,
    private readonly newUlid: (time: number) => string,
  ) {}

  /** 演示与测试用：一个有三个版本的用户预设（id 用传入的随机数生成） */
  seed(now: number, random: () => number) {
    const id = ulid(now - 86_400_000 * 3, random);
    const v1 = `${BUILTIN_DESCRIPTION_BODY}\nPrefer concrete nouns over adjectives.`;
    const v2 = BUILTIN_DESCRIPTION_BODY.replace(
      "in 1 to 4 sentences and at most 120 words",
      "in 3 to 6 sentences and at most 200 words",
    );
    const v3 = `${v2}\nDescribe the lighting and the color palette in the last sentence.`;
    const versions = [v1, v2, v3].map((body, i) => ({
      n: i + 1,
      body,
      sha256: bodySha256(body),
      createdAt: now - 86_400_000 * (3 - i),
    }));
    this.presets.set(id, {
      id,
      purpose: DESCRIPTION_PURPOSE,
      name: "详细描述",
      versions,
      createdAt: now - 86_400_000 * 3,
      updatedAt: now - 86_400_000,
    });
  }

  purposes(): PromptPurposeInfo[] {
    return PURPOSES.map((purpose) => ({
      purpose,
      builtin_preset: `builtin:${purpose}`,
      prompt_version: DESCRIPTION_PROMPT_VERSION,
      output_contract: DESCRIPTION_OUTPUT_CONTRACT,
    }));
  }

  outputContract(_purpose: PromptPurpose = DESCRIPTION_PURPOSE): string {
    return DESCRIPTION_OUTPUT_CONTRACT;
  }

  private builtin(purpose: PromptPurpose): PresetRow {
    return {
      id: `builtin:${purpose}`,
      purpose,
      name: BUILTIN_NAME,
      versions: [
        {
          n: 1,
          body: BUILTIN_DESCRIPTION_BODY,
          sha256: bodySha256(BUILTIN_DESCRIPTION_BODY),
          createdAt: 0,
        },
      ],
      createdAt: 0,
      updatedAt: 0,
    };
  }

  private row(id: string): PresetRow | null {
    if (id.startsWith("builtin:")) {
      const purpose = id.slice(8) as PromptPurpose;
      return PURPOSES.includes(purpose) ? this.builtin(purpose) : null;
    }
    return this.presets.get(id) ?? null;
  }

  private require(id: string): PresetRow {
    if (!ID.test(id)) throw new MockHttpError(404, "not_found", "invalid preset id");
    const r = this.row(id);
    if (!r) throw new MockHttpError(404, "not_found", "preset not found");
    return r;
  }

  private time(r: PresetRow, ms: number): string | null {
    return r.id.startsWith("builtin:") ? null : isoSeconds(ms);
  }

  private view(r: PresetRow): PromptPreset {
    return {
      preset_id: r.id,
      purpose: r.purpose,
      name: r.name,
      builtin: r.id.startsWith("builtin:"),
      versions: [...r.versions].reverse().map(
        (v): PromptVersion => ({
          version: v.n,
          body: v.body,
          sha256: v.sha256,
          created_at: this.time(r, v.createdAt),
        }),
      ),
      created_at: this.time(r, r.createdAt),
      updated_at: this.time(r, r.updatedAt),
    };
  }

  private summary(r: PresetRow): PromptPresetSummary {
    const latest = r.versions[r.versions.length - 1] as VersionRow;
    return {
      preset_id: r.id,
      purpose: r.purpose,
      name: r.name,
      builtin: r.id.startsWith("builtin:"),
      latest: {
        version: latest.n,
        sha256: latest.sha256,
        created_at: this.time(r, latest.createdAt),
      },
      created_at: this.time(r, r.createdAt),
      updated_at: this.time(r, r.updatedAt),
    };
  }

  list(purpose: string | null): PromptPresetSummary[] {
    if (purpose !== null && !PURPOSES.includes(purpose as PromptPurpose)) {
      throw bad("purpose");
    }
    const out: PromptPresetSummary[] = [];
    for (const p of PURPOSES) {
      if (purpose !== null && p !== purpose) continue;
      out.push(this.summary(this.builtin(p)));
      const users = [...this.presets.values()]
        .filter((r) => r.purpose === p)
        .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0));
      for (const r of users) out.push(this.summary(r));
    }
    return out;
  }

  get(id: string): PromptPreset {
    return this.view(this.require(id));
  }

  nameOf(id: string): string | null {
    return this.row(id)?.name ?? null;
  }

  private nameTaken(purpose: PromptPurpose, name: string, except: string | null): boolean {
    if (name === BUILTIN_NAME) return true;
    for (const r of this.presets.values()) {
      if (r.purpose === purpose && r.name === name && r.id !== except) return true;
    }
    return false;
  }

  create(raw: Record<string, unknown>): PromptPreset {
    onlyKeys(raw, ["purpose", "name", "body"]);
    const purpose = raw.purpose as PromptPurpose;
    if (!PURPOSES.includes(purpose)) throw bad("purpose");
    const name = normalizeName(raw.name);
    const body = normalizeBody(raw.body);
    if (this.nameTaken(purpose, name, null)) {
      throw new MockHttpError(409, "conflict", "name exists");
    }
    const now = Date.now();
    const id = this.newUlid(now);
    const row: PresetRow = {
      id,
      purpose,
      name,
      versions: [{ n: 1, body, sha256: bodySha256(body), createdAt: now }],
      createdAt: now,
      updatedAt: now,
    };
    this.presets.set(id, row);
    this.emit();
    return this.view(row);
  }

  /** 保存新版本；正文与最新版本相同时不产生新版本（created 为 false） */
  saveVersion(
    id: string,
    raw: Record<string, unknown>,
  ): { preset: PromptPreset; created: boolean } {
    const r = this.require(id);
    onlyKeys(raw, ["body"]);
    const body = normalizeBody(raw.body);
    if (r.id.startsWith("builtin:")) throw new MockHttpError(409, "conflict", "builtin preset");
    const latest = r.versions[r.versions.length - 1] as VersionRow;
    if (latest.body === body) return { preset: this.view(r), created: false };
    const now = Date.now();
    r.versions.push({ n: latest.n + 1, body, sha256: bodySha256(body), createdAt: now });
    r.updatedAt = now;
    this.emit();
    return { preset: this.view(r), created: true };
  }

  rename(id: string, raw: Record<string, unknown>): PromptPreset {
    const r = this.require(id);
    onlyKeys(raw, ["name"]);
    const name = normalizeName(raw.name);
    if (r.id.startsWith("builtin:")) throw new MockHttpError(409, "conflict", "builtin preset");
    if (this.nameTaken(r.purpose, name, r.id)) {
      throw new MockHttpError(409, "conflict", "name exists");
    }
    if (r.name !== name) {
      r.name = name;
      r.updatedAt = Date.now();
    }
    this.emit();
    return this.view(r);
  }

  delete(id: string) {
    const r = this.require(id);
    if (r.id.startsWith("builtin:")) throw new MockHttpError(409, "conflict", "builtin preset");
    this.presets.delete(r.id);
    this.emit();
  }

  /** 运行标注时的引用：格式、预设（用途为画面描述）与版本存在，否则 400（details.path 为 path） */
  checkRef(raw: unknown, path: string): PromptRef {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw bad(path);
    const ref = raw as Record<string, unknown>;
    for (const k of Object.keys(ref)) {
      if (k !== "preset" && k !== "version") throw bad(path, `unknown field ${k}`);
    }
    const preset = ref.preset;
    const version = ref.version ?? null;
    if (typeof preset !== "string" || !ID.test(preset)) throw bad(path);
    if (
      version !== null &&
      (typeof version !== "number" || !Number.isInteger(version) || version < 1)
    ) {
      throw bad(path);
    }
    const r = this.row(preset);
    if (!r || r.purpose !== DESCRIPTION_PURPOSE) throw bad(path, "prompt preset not found");
    if (version !== null && !r.versions.some((v) => v.n === version)) {
      throw bad(path, "prompt version not found");
    }
    return { preset, version };
  }

  /** 开始执行时解析为具体的版本与正文；预设已被删除时为 null */
  resolve(ref: PromptRef | null): ResolvedPrompt | null {
    const r = this.row(ref?.preset ?? DESCRIPTION_BUILTIN);
    if (!r) return null;
    const v =
      ref?.version !== null && ref?.version !== undefined
        ? r.versions.find((x) => x.n === ref.version)
        : r.versions[r.versions.length - 1];
    if (!v) return null;
    return {
      preset: r.id,
      version: v.n,
      body: v.body,
      sha256: v.sha256,
      promptVersion: DESCRIPTION_PROMPT_VERSION,
    };
  }
}
