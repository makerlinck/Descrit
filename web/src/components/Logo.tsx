// 品牌标志：编译矩阵符号 + 字标「Descrıt」（design/brand/README.md）。
// 基线列为品牌强调色 #3B7CFF；输出列用 text/primary，随主题变化（design/ui-v1/NOTES.md）。
import { t } from "../i18n/zh";
import s from "./Logo.module.css";

export function LogoMark({ size = 16 }: { size?: number }) {
  return (
    <svg
      className={s.mark}
      width={size}
      height={size}
      viewBox="0 0 16 16"
      aria-hidden="true"
      focusable="false"
    >
      <rect x="1" y="1" width="4" height="4" rx="0.5" className={s.base} />
      <rect x="1" y="6" width="4" height="4" rx="0.5" className={s.base} />
      <rect x="1" y="11" width="4" height="4" rx="0.5" className={s.base} />
      <rect x="6" y="1" width="4" height="4" rx="0.5" className={s.output} />
      <rect x="11" y="6" width="4" height="4" rx="0.5" className={s.output} />
      <rect x="6" y="11" width="4" height="4" rx="0.5" className={s.output} />
    </svg>
  );
}

/** 字标：无点 ı，i 的点换成强调色方块 */
export function Wordmark({ size = 14 }: { size?: number }) {
  const name = t.app.name;
  const i = name.indexOf("i");
  return (
    <span className={s.wordmark} style={{ fontSize: size }} role="img" aria-label={name}>
      <span aria-hidden="true">
        {i >= 0 ? (
          <>
            {name.slice(0, i)}
            <span className={s.dotless}>ı</span>
            {name.slice(i + 1)}
          </>
        ) : (
          name
        )}
      </span>
    </span>
  );
}
