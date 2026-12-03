import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { Button, Input, ProgressBar, SegmentControl, Switch } from "@proxyshard/shardx-ui-kit";
import { proxyList, type ProxyEntry } from "../../../entities/proxy";
import {
  chromeDetect, chromeValidate, refreshEngineStatus, runtimeInstallEngine, useEngineStatus,
  type ChromeValidation, type Settings,
} from "../../../entities/settings";
import { useT, LANG_OPTIONS, type Lang } from "../../../shared/i18n";
import { registerCommittable } from "../../../shared/lib/commitField";
import { explainError, rawError } from "../../../shared/lib/errors";
import { fmtBytesProgress } from "../../../shared/lib/format";
import { toast } from "../../../shared/model/toast";
import type { RtFailed, RtProgress } from "../../../shared/types";
import { SelectField } from "../../../shared/ui/SelectField";
import { setOnDemandInstall } from "../../../widgets/FirstRunGate/engineUpdate";
import { SettingRow, SettingsGroup, type SettingsProps } from "../SettingRow";

function normalizeChromePathInput(raw: string): string {
  const trimmed = raw.trim();
  if (trimmed.length >= 2 && trimmed.startsWith("\"") && trimmed.endsWith("\"")) {
    return trimmed.slice(1, -1).trim();
  }
  return trimmed;
}

export function GeneralSection({ s, saved, setS, p, setP }: SettingsProps & { saved?: Settings }) {
  const t = useT();
  return (
    <SettingsGroup>
      <SettingRow
        id="language"
        title={t("settings.interfaceLanguageLabel")}
        help={t("settings.languageHelp")}
        control={({ labelId, helpId }) => (
          // Short: the longest choice is one word (CRAFT-31).
          <div className="w-[160px]">
            <SelectField<Lang>
              aria-labelledby={labelId}
              aria-describedby={helpId}
              value={p.lang}
              onChange={(v) => setP("lang", v)}
              options={LANG_OPTIONS.map((o) => ({ value: o.value, label: o.label }))}
            />
          </div>
        )}
      />
      <BrowserEngineRow s={s} saved={saved} setS={setS} />
      {/* The page-wide single keys (C, /, ?, G), on by default; kept in this
          window's storage, changed on Save (O14, WCAG 2.1.4). */}
      <SettingRow
        id="single-keys"
        title={t("settings.singleKeysLabel")}
        help={t("settings.singleKeysHelp")}
        control={({ labelId, helpId }) => (
          <Switch aria-labelledby={labelId} aria-describedby={helpId} checked={p.singleKeys} onChange={(on) => setP("singleKeys", on)} />
        )}
      />
      <SettingRow
        id="tray"
        title={t("settings.trayLabel")}
        help={t("settings.trayHelp")}
        control={({ labelId, helpId }) => (
          <Switch aria-labelledby={labelId} aria-describedby={helpId} checked={s.minimize_to_tray ?? true} onChange={(on) => setS({ ...s, minimize_to_tray: on })} />
        )}
      />
      {/* Its help says plainly where the request goes from (owner, §3.8). */}
      <SettingRow
        id="ext-update-check"
        title={t("settings.extUpdateCheckLabel")}
        help={t("settings.extUpdateCheckHelp")}
        control={({ labelId, helpId }) => (
          <Switch aria-labelledby={labelId} aria-describedby={helpId} checked={s.ext_update_check ?? true} onChange={(on) => setS({ ...s, ext_update_check: on })} />
        )}
      />
      <StoreProxyRow s={s} setS={setS} />
    </SettingsGroup>
  );
}

/// The saved proxy the launcher reaches the Web Store through (#154); none, it does not.
function StoreProxyRow({ s, setS }: Pick<SettingsProps, "s" | "setS">) {
  const t = useT();
  const [proxies, setProxies] = useState<ProxyEntry[]>([]);
  useEffect(() => { void proxyList().then(setProxies, () => setProxies([])); }, []);
  const chosen = s.store_proxy ?? "";
  // A deleted proxy still shows as chosen, so the help can say why nothing is checked.
  const gone = chosen !== "" && proxies.length > 0 && !proxies.some((p) => p.id === chosen);
  return (
    <SettingRow
      id="store-proxy"
      title={t("settings.storeProxyTitle")}
      help={t("settings.storeProxyHelp")}
      control={({ labelId, helpId }) => (
        <div className="w-[240px]">
          <SelectField
            aria-labelledby={labelId}
            aria-describedby={helpId}
            value={chosen}
            onChange={(v) => setS({ ...s, store_proxy: v === "" ? null : v })}
            options={[
              { value: "", label: t("settings.storeProxyNone") },
              ...(gone ? [{ value: chosen, label: t("settings.storeProxyGone") }] : []),
              ...proxies.map((p) => ({ value: p.id, label: p.name.trim() || `${p.host}:${p.port}` })),
            ]}
          />
        </div>
      )}
    />
  );
}

function BrowserEngineRow({ s, saved, setS }: Pick<SettingsProps, "s" | "setS"> & { saved?: Settings }) {
  const t = useT();
  const status = useEngineStatus();
  const chromixDefaultBuild = status?.chromix_default_build === true;
  const selectorValue = chromixDefaultBuild
    ? (s.browser_engine === "chrome" ? "chrome" : "chromix")
    : (s.browser_engine === "chromix" || s.browser_engine === "chrome" ? s.browser_engine : "");

  const [detectedPath, setDetectedPath] = useState<string | null>(null);
  const effectiveDetected = status?.detected_chrome_path ?? detectedPath;
  const customPath = s.chrome_path?.trim() ?? "";
  const effectiveChromePath = customPath || effectiveDetected || "";

  const [validation, setValidation] = useState<ChromeValidation | null>(null);
  const [validating, setValidating] = useState(false);

  const [installing, setInstalling] = useState(false);
  const [prog, setProg] = useState<RtProgress | null>(null);
  const [installErr, setInstallErr] = useState<string | null>(null);
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => { mountedRef.current = false; };
  }, []);

  useEffect(() => {
    if (selectorValue !== "chrome") return;
    let cancelled = false;
    if (!customPath) {
      if (status?.detected_chrome_path && status.chrome_validation?.path === status.detected_chrome_path) {
        setValidation(status.chrome_validation);
        setValidating(false);
        return;
      }
      if (!effectiveDetected) {
        setValidating(true);
        void chromeDetect()
          .then((found) => {
            if (cancelled) return;
            setDetectedPath(found);
            if (!found) {
              setValidation(null);
              setValidating(false);
              return;
            }
            return chromeValidate(found).then((res) => {
              if (!cancelled) { setValidation(res); setValidating(false); }
            });
          })
          .catch(() => { if (!cancelled) setValidating(false); });
        return () => { cancelled = true; };
      }
    }
    if (!effectiveChromePath) {
      setValidation(null);
      setValidating(false);
      return;
    }
    setValidating(true);
    const timer = setTimeout(() => {
      void chromeValidate(effectiveChromePath)
        .then((res) => { if (!cancelled) setValidation(res); })
        .catch((e) => {
          if (!cancelled) setValidation({ valid: false, path: effectiveChromePath, version: null, error: String(e) });
        })
        .finally(() => { if (!cancelled) setValidating(false); });
    }, 150);
    return () => { cancelled = true; clearTimeout(timer); };
  }, [selectorValue, customPath, effectiveDetected, effectiveChromePath, status]);

  const downloadChromix = useCallback(async () => {
    if (installing) return;
    setInstalling(true);
    setInstallErr(null);
    setProg(null);
    setOnDemandInstall(true);
    let unProg: (() => void) | undefined;
    let unDone: (() => void) | undefined;
    let unFailed: (() => void) | undefined;
    try {
      [unProg, unDone, unFailed] = await Promise.all([
        listen<RtProgress>("runtime:progress", (e) => {
          if (mountedRef.current) setProg(e.payload);
        }),
        listen("runtime:done", () => {
          if (mountedRef.current) setProg(null);
        }),
        listen<RtFailed>("runtime:failed", (e) => {
          if (mountedRef.current) setInstallErr(e.payload.message);
        }),
      ]);
      await runtimeInstallEngine("chromix");
      await refreshEngineStatus();
    } catch (e) {
      if (mountedRef.current) {
        setInstallErr(rawError(e) ?? String(e));
      } else {
        toast.fail({ title: t("firstRunGate.failedInstallTitle"), detail: e });
      }
    } finally {
      unProg?.();
      unDone?.();
      unFailed?.();
      setOnDemandInstall(false);
      if (mountedRef.current) setInstalling(false);
    }
  }, [installing, t]);

  // Saving Chromix in a pre-cutover build triggers on-demand install if missing.
  const prevSavedRef = useRef(saved);
  useEffect(() => {
    const prev = prevSavedRef.current;
    prevSavedRef.current = saved;
    if (
      prev && saved && prev !== saved
      && saved.browser_engine === "chromix"
      && status && !status.chromix_default_build && !status.chromix_installed
      && !installing
    ) {
      void downloadChromix();
    }
  }, [saved, status, installing, downloadChromix]);

  const emptyChromePath = saved?.chrome_path === undefined ? undefined : null;
  const emptyEngine = saved?.browser_engine === undefined ? undefined : null;

  const chromeInputRef = useRef<HTMLInputElement>(null);
  const commitChromePath = () => {
    if (s.chrome_path === undefined || s.chrome_path === null) return;
    const normalized = normalizeChromePathInput(s.chrome_path);
    const next = normalized === "" ? emptyChromePath : normalized;
    if (next !== s.chrome_path) setS({ ...s, chrome_path: next });
  };
  const latestCommit = useRef(commitChromePath);
  useLayoutEffect(() => { latestCommit.current = commitChromePath; });
  useEffect(() => registerCommittable({
    owns: (el) => el === chromeInputRef.current,
    commit: () => latestCommit.current(),
  }), []);

  const browseChrome = async () => {
    const picked = await open({ multiple: false, directory: false, title: t("settings.chromePickTitle") });
    if (typeof picked === "string") {
      const normalized = normalizeChromePathInput(picked);
      if (normalized) setS({ ...s, chrome_path: normalized });
    }
  };

  const clearChromePath = () => {
    setS({ ...s, chrome_path: emptyChromePath });
  };

  const useDefault = () => {
    setS({ ...s, browser_engine: emptyEngine });
  };

  const onSelectEngine = (value: string) => {
    if (chromixDefaultBuild) {
      if (value === "chromix") {
        if (selectorValue === "chromix" && s.browser_engine !== "shardx") return;
        setS({ ...s, browser_engine: saved?.browser_engine == null ? emptyEngine : "chromix" });
      } else {
        setS({ ...s, browser_engine: "chrome" });
      }
    } else {
      setS({ ...s, browser_engine: value as "chromix" | "chrome" });
    }
  };

  const below = (() => {
    if (!chromixDefaultBuild && selectorValue === "") {
      return (
        <p data-engine-default-note className="m-0 text-help text-text-sub-600">
          {t("settings.enginePreCutoverDefault")}
        </p>
      );
    }
    if (selectorValue === "chromix") {
      const missing = !chromixDefaultBuild && !!status && !status.chromix_installed;
      return (
        <div className="flex flex-col gap-2">
          <div className="flex flex-wrap items-center gap-2">
            {installing ? (
              <span className="text-help text-text-sub-600">
                {prog?.phase === "extract"
                  ? t("firstRunGate.extracting")
                  : prog
                    ? t("engineUpdate.downloaded", { progress: fmtBytesProgress(prog.received, prog.total) })
                    : t("firstRunGate.contactingCdn")}
              </span>
            ) : missing ? (
              <>
                <span className="text-help text-text-sub-600">{t("settings.engineChromixNotInstalled")}</span>
                <Button data-chromix-download variant="primary" mode="stroke" size="2xsmall" onClick={() => void downloadChromix()}>
                  {t("settings.engineDownloadChromix")}
                </Button>
              </>
            ) : status?.chromix_installed ? (
              <span className="text-help text-text-sub-600">
                {status.chromix_version
                  ? t("settings.engineChromixReadyVersion", { version: status.chromix_version })
                  : t("settings.engineChromixReady")}
              </span>
            ) : null}
            {!chromixDefaultBuild && (
              <Button data-engine-use-default variant="neutral" mode="ghost" size="2xsmall" onClick={useDefault}>
                {t("settings.engineUseDefault")}
              </Button>
            )}
          </div>
          {installing && (
            <ProgressBar aria-label={t("settings.engineDownloadChromix")} value={prog?.percent ?? 0} color="primary" />
          )}
          {installErr && (
            <p data-engine-install-error role="alert" className="m-0 text-help text-error-text">
              {explainError(installErr) ?? installErr}
            </p>
          )}
        </div>
      );
    }
    // Google Chrome selected.
    return (
      <div className="flex flex-col gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <div className="min-w-[220px] flex-1">
            <Input
              ref={chromeInputRef}
              aria-label={t("settings.chromePathLabel")}
              inputSize="xsmall"
              className="mono"
              spellCheck={false}
              value={s.chrome_path ?? ""}
              placeholder={effectiveDetected ?? t("settings.chromePathPlaceholder")}
              onChange={(e) => {
                const v = e.target.value;
                setS({ ...s, chrome_path: v.trim() === "" ? emptyChromePath : v });
              }}
              onBlur={commitChromePath}
            />
          </div>
          <Button variant="neutral" mode="stroke" size="xsmall" onClick={() => void browseChrome()}>
            {t("settings.chromeBrowse")}
          </Button>
          {s.chrome_path && (
            <Button variant="neutral" mode="ghost" size="xsmall" onClick={clearChromePath}>
              {effectiveDetected ? t("settings.chromeUseDetected") : t("settings.chromeClearPath")}
            </Button>
          )}
          {!chromixDefaultBuild && (
            <Button data-engine-use-default variant="neutral" mode="ghost" size="xsmall" onClick={useDefault}>
              {t("settings.engineUseDefault")}
            </Button>
          )}
        </div>
        {validating ? (
          <p className="m-0 text-help text-text-soft-400">{t("settings.chromeChecking")}</p>
        ) : !effectiveChromePath ? (
          <p data-chrome-error role="alert" className="m-0 text-help text-error-text">{t("settings.chromeNotFound")}</p>
        ) : validation && !validation.valid ? (
          <p data-chrome-error role="alert" className="m-0 text-help text-error-text">
            {validation.error ? (explainError(validation.error) ?? validation.error) : t("settings.chromeInvalid")}
          </p>
        ) : validation?.valid ? (
          <p data-chrome-ready className="m-0 text-help text-text-sub-600">
            {validation.version ? t("settings.chromeReadyVersion", { version: validation.version }) : t("settings.chromeReady")}
          </p>
        ) : null}
      </div>
    );
  })();

  return (
    <SettingRow
      id="browser-engine"
      title={t("settings.engineTitle")}
      help={t("settings.engineHelp")}
      control={({ labelId, helpId }) => (
        <SegmentControl
          fit
          aria-labelledby={labelId}
          aria-describedby={helpId}
          size="xsmall"
          value={selectorValue}
          onChange={onSelectEngine}
          items={[
            { value: "chromix", label: chromixDefaultBuild ? t("settings.engineChromixDefault") : t("settings.engineChromix") },
            { value: "chrome", label: t("settings.engineChrome") },
          ]}
        />
      )}
      below={below}
    />
  );
}
