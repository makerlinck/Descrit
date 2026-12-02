// 复制到剪贴板的图标按钮（设置 · 关于、模型目录、提示词的版本、调用记录的各块）。
import { Check, Copy } from "lucide-react";
import { useEffect, useState } from "react";
import { t } from "../i18n/zh";
import { IconButton } from "./ui";

/** label 为按钮的无障碍名称（默认「复制」）；复制成功后短暂显示「已复制」 */
export function CopyButton({ text, label }: { text: string; label?: string }) {
  const [copied, setCopied] = useState(false);
  useEffect(() => {
    if (!copied) return;
    const timer = setTimeout(() => setCopied(false), 1500);
    return () => clearTimeout(timer);
  }, [copied]);
  return (
    <IconButton
      label={copied ? t.settings.copied : (label ?? t.settings.copy)}
      onClick={() => {
        void navigator.clipboard?.writeText(text).then(() => setCopied(true));
      }}
    >
      {copied ? <Check /> : <Copy />}
    </IconButton>
  );
}
