// 设置弹窗（docs/07 S10，design/ui-v1 S10）：左侧分区列表，右侧分区内容。
// M1 只有「外观」与「关于」两个分区，其它分区不显示；偏好修改后立即生效，没有保存按钮。
import { Check, Copy, Info, Sun, X } from "lucide-react";
import { useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useMeta } from "../../api/hooks";
import { LogoMark, Wordmark } from "../../components/Logo";
import { cx, IconButton, Kbd, Segmented, uiStyles as u } from "../../components/ui";
import { useModal } from "../../components/useModal";
import { t } from "../../i18n/zh";
import {
  setThemePreference,
  THEME_PREFERENCES,
  type ThemePreference,
  useThemePreference,
} from "../../lib/theme";
import { type SettingsSection, ui, useUi } from "../../shell/uiStore";
import s from "./SettingsDialog.module.css";

const SECTIONS: { key: SettingsSection; Icon: typeof Sun }[] = [
  { key: "appearance", Icon: Sun },
  { key: "about", Icon: Info },
];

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

function CopyButton({ text }: { text: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <IconButton
      label={copied ? t.settings.copied : t.settings.copy}
      onClick={() => {
        void navigator.clipboard?.writeText(text).then(() => {
          setCopied(true);
          setTimeout(() => setCopied(false), 1500);
        });
      }}
    >
      {copied ? <Check /> : <Copy />}
    </IconButton>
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
                onClick={() => ui.setSettingsSection(key)}
              >
                <Icon aria-hidden="true" />
                {t.settings.sections[key]}
              </button>
            </div>
          ))}
        </nav>
        <section className={s.content}>
          <header className={s.header}>
            <h3 id={titleId} className={s.title}>
              {t.settings.sections[section]}
            </h3>
            <div className={s.headerActions}>
              <Kbd>Esc</Kbd>
              <IconButton label={t.common.close} onClick={() => ui.closeSettings()}>
                <X />
              </IconButton>
            </div>
          </header>
          <div className={s.body}>{section === "appearance" ? <Appearance /> : <About />}</div>
        </section>
      </div>
    </div>,
    document.body,
  );
}
