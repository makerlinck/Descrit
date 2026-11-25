// 解锁对话框：遇到 401 时显示，只有 token 输入框与按钮（plan §4.3 鉴权）。
import { useQueryClient } from "@tanstack/react-query";
import { KeyRound } from "lucide-react";
import { useState } from "react";
import { refreshAll } from "../api/hooks";
import { Dialog } from "../components/Dialog";
import { Button, uiStyles } from "../components/ui";
import { t } from "../i18n/zh";
import { useAuthState } from "./authStore";
import { createSession } from "./session";
import s from "./UnlockDialog.module.css";

export function UnlockDialog() {
  const state = useAuthState();
  const qc = useQueryClient();
  const [token, setToken] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async () => {
    if (!token.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const ok = await createSession(token.trim());
      if (ok) {
        setToken("");
        await refreshAll(qc);
      } else {
        setError(t.auth.invalid);
      }
    } catch {
      setError(t.errors.byCode.network);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog
      open={state === "locked"}
      onClose={() => {}}
      title={t.auth.title}
      hideHeader
      closeOnScrim={false}
      style={{ width: 360 }}
    >
      <form
        className={s.form}
        onSubmit={(e) => {
          e.preventDefault();
          void submit();
        }}
      >
        <KeyRound className={s.icon} aria-hidden="true" />
        <input
          className={uiStyles.input}
          type="password"
          autoComplete="off"
          aria-label={t.auth.tokenLabel}
          placeholder={t.auth.tokenLabel}
          value={token}
          onChange={(e) => setToken(e.target.value)}
          aria-invalid={error !== null}
        />
        {error ? (
          <span className={s.error} role="alert">
            {error}
          </span>
        ) : null}
        <Button type="submit" variant="primary" disabled={busy || !token.trim()}>
          {t.auth.submit}
        </Button>
      </form>
    </Dialog>
  );
}
