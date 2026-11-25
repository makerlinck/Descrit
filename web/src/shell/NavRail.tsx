// 左侧导航：只放工作对象。M1 只有「资源库」，其它导航项在功能实现前隐藏（plan §4.3）。
import { Images } from "lucide-react";
import { NavLink } from "react-router";
import { cx } from "../components/ui";
import { t } from "../i18n/zh";
import s from "./NavRail.module.css";

const ITEMS = [{ to: "/library", label: t.shell.nav.library, Icon: Images }] as const;

export function NavRail() {
  return (
    <nav className={s.rail} aria-label={t.shell.navLabel}>
      {ITEMS.map(({ to, label, Icon }) => (
        <NavLink key={to} to={to} className={({ isActive }) => cx(s.item, isActive && s.active)}>
          <Icon aria-hidden="true" />
          <span>{label}</span>
        </NavLink>
      ))}
    </nav>
  );
}
