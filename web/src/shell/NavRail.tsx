// 左侧导航：只放工作对象（plan §4.3）。M3：资源库、抽检、数据集、问题、词表；「审核」在实现前隐藏。
// 「编译配置」是数据集页的二级入口（docs/07 S4），不在导航中。
// 「问题」带 open 计数（/api/issues/stats），为 0 时不显示。
import { BookOpen, ClipboardCheck, Database, Images, TriangleAlert } from "lucide-react";
import { NavLink, useLocation } from "react-router";
import { useIssueStats } from "../api/review";
import { cx } from "../components/ui";
import { t } from "../i18n/zh";
import { formatCount } from "../lib/format";
import s from "./NavRail.module.css";

const ITEMS = [
  { to: "/library", label: t.shell.nav.library, Icon: Images },
  { to: "/review", label: t.shell.nav.review, Icon: ClipboardCheck },
  { to: "/datasets", label: t.shell.nav.datasets, Icon: Database },
  { to: "/issues", label: t.shell.nav.issues, Icon: TriangleAlert },
  { to: "/vocab", label: t.shell.nav.vocab, Icon: BookOpen },
] as const;

export function NavRail() {
  const stats = useIssueStats();
  const open = stats.data?.open ?? 0;
  const onProfiles = useLocation().pathname.startsWith("/profiles");
  return (
    <nav className={s.rail} aria-label={t.shell.navLabel}>
      {ITEMS.map(({ to, label, Icon }) => (
        <NavLink
          key={to}
          to={to}
          // 编译配置是数据集页的二级入口：在编译配置页时「数据集」为当前项
          className={({ isActive }) =>
            cx(s.item, (isActive || (to === "/datasets" && onProfiles)) && s.active)
          }
        >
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
