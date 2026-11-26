// 左侧导航：只放工作对象（plan §4.3）。M2b：资源库、抽检、问题、词表；「审核」「数据集」在实现前隐藏。
// 「问题」带 open 计数（/api/issues/stats），为 0 时不显示。
import { BookOpen, ClipboardCheck, Images, TriangleAlert } from "lucide-react";
import { NavLink } from "react-router";
import { useIssueStats } from "../api/review";
import { cx } from "../components/ui";
import { t } from "../i18n/zh";
import { formatCount } from "../lib/format";
import s from "./NavRail.module.css";

const ITEMS = [
  { to: "/library", label: t.shell.nav.library, Icon: Images },
  { to: "/review", label: t.shell.nav.review, Icon: ClipboardCheck },
  { to: "/issues", label: t.shell.nav.issues, Icon: TriangleAlert },
  { to: "/vocab", label: t.shell.nav.vocab, Icon: BookOpen },
] as const;

export function NavRail() {
  const stats = useIssueStats();
  const open = stats.data?.open ?? 0;
  return (
    <nav className={s.rail} aria-label={t.shell.navLabel}>
      {ITEMS.map(({ to, label, Icon }) => (
        <NavLink key={to} to={to} className={({ isActive }) => cx(s.item, isActive && s.active)}>
          <span className={s.icon}>
            <Icon aria-hidden="true" />
            {to === "/issues" && open > 0 ? (
              <span className={s.badge}>{open > 999 ? t.shell.badgeMax : formatCount(open)}</span>
            ) : null}
          </span>
          <span>{label}</span>
        </NavLink>
      ))}
    </nav>
  );
}
