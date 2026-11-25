// 复制到剪贴板的图标按钮（设置 · 关于、模型目录）。
import { Check, Copy } from "lucide-react";
import { useState } from "react";
import { IconButton } from "../../components/ui";
import { t } from "../../i18n/zh";

export function CopyButton({ text }: { text: string }) {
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
