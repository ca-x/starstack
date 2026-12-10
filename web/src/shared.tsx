import { useEffect, useRef, useState } from "react";
import { languageName, t } from "./locale";
import logo from "./assets/logo-display.webp";
import { EuiButton, EuiIcon, type IconType } from "@elastic/eui";

export function Brand() {
  return <span className="brand"><img className="brand-image" src={logo} alt="" width="42" height="42" />StarStack</span>;
}

export function Icon({ type }: { type: IconType }) {
  return <EuiIcon type={type} size="m" aria-hidden="true" />;
}

export function Failure({ error, retry }: { error: string; retry?: () => void }) {
  return <div className="failure" role="alert"><Icon type="alert" /><span>{error}</span>
    {retry && <EuiButton size="s" onClick={retry}>{t("重试")}</EuiButton>}
  </div>;
}

export function Language({ name }: { name: string }) {
  const colors: Record<string, string> = {
    Rust: "#a65835", Go: "#07869c", TypeScript: "#3178c6", JavaScript: "#b69510",
    Python: "#376e9b", Swift: "#d35a36", Java: "#aa6720", HTML: "#ca593b", CSS: "#7552a1",
    Shell: "#47864e", Ruby: "#aa3939", "C++": "#aa527f", C: "#626d7b", Kotlin: "#7961ae",
  };
  return <span className="language"><i style={{ background: colors[name] || "#70857d" }} />{languageName(name)}</span>;
}

// Self-hosted instances can be served from a plain HTTP address.
function legacyCopy(text: string, button: HTMLButtonElement) {
  const field = document.createElement("textarea");
  field.value = text;
  field.readOnly = true;
  field.style.cssText = "position:fixed;inset:0 auto auto 0;opacity:0;pointer-events:none";
  button.parentElement?.append(field);
  field.select();
  try {
    return document.execCommand("copy");
  } finally {
    field.remove();
    button.focus({ preventScroll: true });
  }
}

export function CopyRepositoryUrl({ url, name, compact = false }: { url: string; name: string; compact?: boolean }) {
  const [feedback, setFeedback] = useState<"copied" | "failed">();
  const timer = useRef<number>();
  useEffect(() => () => window.clearTimeout(timer.current), []);

  async function copy(button: HTMLButtonElement) {
    window.clearTimeout(timer.current);
    try {
      if (navigator.clipboard) await navigator.clipboard.writeText(url);
      else if (!legacyCopy(url, button)) throw new Error();
      setFeedback("copied");
    } catch {
      setFeedback("failed");
    }
    window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => setFeedback(undefined), 3000);
  }

  return <span className="repo-url-action">
    <button type="button" className="repo-action-button" data-copied={feedback === "copied"}
      aria-label={compact ? t("复制 {0} 的仓库地址", name) : undefined} title={compact ? t("复制仓库地址") : undefined}
      onClick={event => void copy(event.currentTarget)}>
      <Icon type={feedback === "copied" ? "check" : "copy"} />{!compact && t("复制仓库地址")}
    </button>
    <span className="repo-copy-status" role="status">{feedback === "copied" ? t("已复制地址") : feedback === "failed" ? t("复制失败") : ""}</span>
  </span>;
}
