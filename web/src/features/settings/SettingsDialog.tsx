// 设置弹窗（docs/07 S10，design/ui-v1 S10）：左侧分区列表，右侧分区内容。
// 已实现的分区：外观、审核、模型、LLM 提供方、LLM 提示词、区域提供方、凭据、自动填充来源、关于；尚未实现的分区不显示。
// 偏好修改后立即生效，没有保存按钮。提供方有问题（凭据缺失）或本次会话中最近一次请求失败时，分区上显示红点。
import {
  Bot,
  ClipboardCheck,
  Cpu,
  Info,
  KeyRound,
  ScanSearch,
  ScrollText,
  Sparkles,
  Sun,
} from "lucide-react";
import { useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useModels } from "../../api/annotation";
import { useMeta } from "../../api/hooks";
import { useLlmProviders, useRegionProviders } from "../../api/providers";
import { CopyButton } from "../../components/CopyButton";
import { LogoMark, Wordmark } from "../../components/Logo";
import { cx, Segmented, uiStyles as u } from "../../components/ui";
import { useModal } from "../../components/useModal";
import { t } from "../../i18n/zh";
import { formatCount } from "../../lib/format";
import {
  setThemePreference,
  THEME_PREFERENCES,
  type ThemePreference,
  useThemePreference,
} from "../../lib/theme";
import { type SettingsSection, ui, useUi } from "../../shell/uiStore";
import { CredentialsSection } from "./Credentials";
import { LlmSection } from "./LlmProviders";
import { AutofillSection, ModelsSection, ReviewSection } from "./ModelSections";
import { PromptsSection } from "./Prompts";
import { useProviderSession } from "./providerSession";
import { RegionSection } from "./RegionProviders";
import s from "./SettingsDialog.module.css";
import { SettingsHeader } from "./SettingsHeader";

const SECTIONS: { key: SettingsSection; Icon: typeof Sun }[] = [
  { key: "appearance", Icon: Sun },
  { key: "review", Icon: ClipboardCheck },
  { key: "models", Icon: Cpu },
  { key: "llm", Icon: Bot },
  { key: "prompts", Icon: ScrollText },
  { key: "regions", Icon: ScanSearch },
  { key: "credentials", Icon: KeyRound },
  { key: "autofill", Icon: Sparkles },
  { key: "about", Icon: Info },
];

/** 提供方需要注意：有 problem，或本次会话中最近一次请求失败 */
function useProviderAttention(open: boolean): { llm: boolean; regions: boolean } {
  const llm = useLlmProviders(open);
  const region = useRegionProviders(open);
  const status = useProviderSession((st) => st.llmStatus);
  const regionTests = useProviderSession((st) => st.regionTests);
  return {
    llm: (llm.data ?? []).some((p) => p.problem !== null || status.get(p.name)?.ok === false),
    regions: (region.data ?? []).some(
      (p) => p.problem !== null || regionTests.get(p.name)?.result.ok === false,
    ),
  };
}

function Appearance() {
  const pref = useThemePreference();
  return (
    <div className={s.rows}>
      <div className={s.row}>
        <span className={s.label}>{t.settings.theme}</span>
        <Segmented<ThemePreference>
          label={t.settings.theme}
          value={pref}
          options={THEME_PREFERENCES.map((p) => ({ value: p, label: t.settings.themes[p] }))}
          onChange={setThemePreference}
        />
      </div>
    </div>
  );
}

function About() {
  const meta = useMeta();
  const m = meta.data;
  return (
    <div className={s.about}>
      <div className={s.lockup}>
        <LogoMark size={40} />
        <Wordmark size={24} />
      </div>
      <dl className={s.rows}>
        <div className={cx(s.row, s.rowAbout)}>
          <dt className={s.labelAbout}>{t.settings.version}</dt>
          <dd className={s.valueMono}>{m?.version ?? ""}</dd>
        </div>
        <div className={cx(s.row, s.rowAbout)}>
          <dt className={s.labelAbout}>{t.settings.mode}</dt>
          <dd className={s.value}>{m ? t.settings.modes[m.mode] : ""}</dd>
        </div>
        <div className={cx(s.row, s.rowAbout)}>
          <dt className={s.labelAbout}>{t.settings.libraryPath}</dt>
          <dd className={s.valueMono}>{m?.library_path ?? ""}</dd>
          {m ? <CopyButton text={m.library_path} /> : null}
        </div>
        <div className={cx(s.row, s.rowAbout)}>
          <dt className={s.labelAbout}>{t.settings.license}</dt>
          <dd className={s.valueMono}>{__APP_LICENSE__}</dd>
        </div>
      </dl>
    </div>
  );
}

export function SettingsDialog() {
  const open = useUi((st) => st.settingsOpen);
  const section = useUi((st) => st.settingsSection);
  const ref = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const models = useModels(open);
  const attention = useProviderAttention(open);
  const [visit, setVisit] = useState(0);

  useModal(
    ref,
    open,
    () => ui.closeSettings(),
    (el) => el.querySelector<HTMLElement>('[aria-current="true"]'),
  );

  if (!open) return null;
  return createPortal(
    <div
      className={u.scrim}
      onPointerDown={(e) => {
        if (e.target === e.currentTarget) ui.closeSettings();
      }}
    >
      <div ref={ref} className={s.dialog} role="dialog" aria-modal="true" aria-labelledby={titleId}>
        <nav className={s.sidebar} aria-label={t.settings.title}>
          <h2 className={s.sidebarTitle}>{t.settings.title}</h2>
          {SECTIONS.map(({ key, Icon }, i) => (
            <div key={key}>
              {i === SECTIONS.length - 1 ? <div className={s.separator} /> : null}
              <button
                type="button"
                className={cx(s.sectionItem, section === key && s.sectionActive)}
                aria-current={section === key ? "true" : undefined}
                onClick={() => {
                  ui.setSettingsSection(key);
                  // 再次点击当前分区：从子页回到分区首页
                  setVisit((v) => v + 1);
                }}
              >
                <Icon aria-hidden="true" />
                {t.settings.sections[key]}
                {key === "models" && models.data ? (
                  <span className={s.sectionCount}>{formatCount(models.data.items.length)}</span>
                ) : null}
                {(key === "llm" || key === "regions") && attention[key] ? (
                  <span className={s.sectionDot}>
                    <span className="visually-hidden">{t.settings.sectionAttention}</span>
                  </span>
                ) : null}
              </button>
            </div>
          ))}
        </nav>
        <section className={s.content}>
          {/* 提供方分区有自己的标头（表格与编辑子页） */}
          {section === "llm" ? (
            <LlmSection key={visit} titleId={titleId} />
          ) : section === "regions" ? (
            <RegionSection key={visit} titleId={titleId} />
          ) : section === "prompts" ? (
            // 不随再次点击重新挂载：编辑中的正文不因此丢失
            <PromptsSection titleId={titleId} />
          ) : (
            <>
              <SettingsHeader titleId={titleId} title={t.settings.sections[section]} />
              <div className={s.body}>
                {section === "appearance" ? (
                  <Appearance />
                ) : section === "review" ? (
                  <ReviewSection />
                ) : section === "models" ? (
                  <ModelsSection />
                ) : section === "credentials" ? (
                  <CredentialsSection />
                ) : section === "autofill" ? (
                  <AutofillSection />
                ) : (
                  <About />
                )}
              </div>
            </>
          )}
        </section>
      </div>
    </div>,
    document.body,
  );
}
