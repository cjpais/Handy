import React, { useEffect, useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { relaunch } from "@tauri-apps/plugin-process";
import { Keyboard, Mic } from "lucide-react";
import { commands } from "@/bindings";
import { useInputAccessStore } from "@/stores/inputAccessStore";
import { Button } from "../../ui/Button";
import { Spinner } from "../../ui/Spinner";
import { TextLink } from "../../ui/TextLink";
import { DoneMark } from "../../shared/DoneMark";
import { OnboardingShell, ScreenHeader, ScreenMain } from "../OnboardingShell";
import { SkipAutoPasteDialog } from "../SkipAutoPasteDialog";
import { useOnboardingStore } from "../onboardingStore";
import type { Permissions as PermissionsState } from "../usePermissions";

interface PermissionRowProps {
  icon: React.ReactNode;
  title: string;
  why: string;
  status: PermissionsState["microphone"];
  /** Its turn: the rows are allowed in order, so only this one is live. */
  next: boolean;
  action: string;
  /** While waiting, what to do in the OS, in place of `why`. */
  instruction?: string;
  /** Replaces the waiting status, for a grant that needs fixing. */
  problem?: string;
  /** Under the row, such as steps to follow. */
  children?: React.ReactNode;
  onRequest: () => void;
}

/** One permission row; the status column's min width stops text re-wrapping. */
const PermissionRow: React.FC<PermissionRowProps> = ({
  icon,
  title,
  why,
  status,
  next,
  action,
  instruction,
  problem,
  children,
  onRequest,
}) => {
  const { t } = useTranslation();
  const waiting = status === "waiting";
  return (
    <div className="grid grid-cols-[46px_1fr_minmax(112px,auto)] items-center gap-x-[18px] py-[18px] [&+&]:border-t [&+&]:border-line">
      {/* A label, not a key: neutral, and "Allowed" alone shows the grant. */}
      <span className="grid size-[46px] place-items-center rounded-[11px] bg-wash text-ink-2">
        {icon}
      </span>
      <div>
        <b className="block font-display text-row font-[650] leading-[1.3]">
          {title}
        </b>
        {((waiting && instruction) || why) && (
          <p
            className={`mt-[2px] mb-0 text-small leading-[1.45] text-pretty ${
              waiting && instruction ? "text-text" : "text-ink-2"
            }`}
          >
            {(waiting && instruction) || why}
          </p>
        )}
      </div>
      {status === "granted" ? (
        <span className="inline-flex items-center justify-self-end gap-[6px] text-small font-semibold text-moss">
          <DoneMark />
          {t("onboarding.permissions.allowed")}
        </span>
      ) : problem ? (
        <span className="justify-self-end text-small font-semibold text-warning">
          {problem}
        </span>
      ) : waiting ? (
        <span className="inline-flex items-center justify-self-end gap-[6px] text-small text-ink-3">
          <Spinner className="shrink-0" />
          {t("onboarding.permissions.waiting")}
        </span>
      ) : (
        <Button
          variant="primary"
          size="md"
          disabled={!next}
          onClick={onRequest}
          className="justify-self-end"
        >
          {action}
        </Button>
      )}
      {children && <div className="col-span-3">{children}</div>}
    </div>
  );
};

/** A button's name in System Settings, or one of its + and − buttons. */
const SettingsKey: React.FC<{ children?: React.ReactNode }> = ({
  children,
}) => (
  <kbd className="rounded-[6px] border border-line-strong bg-background px-[6px] py-[1px] font-ui text-label font-semibold whitespace-nowrap">
    {children}
  </kbd>
);

const Steps: React.FC<{ keys: string[] }> = ({ keys }) => (
  <ol className="m-0 grid list-none gap-[8px] p-0">
    {keys.map((key, i) => (
      <li
        key={key}
        className="grid grid-cols-[22px_1fr] gap-[10px] text-[14px] leading-[22px]"
      >
        <span
          aria-hidden="true"
          className="grid size-[22px] place-items-center rounded-full bg-line text-label font-[650]"
        >
          {i + 1}
        </span>
        <span>
          <Trans
            i18nKey={key}
            components={{ key: <SettingsKey />, b: <b /> }}
          />
        </span>
      </li>
    ))}
  </ol>
);

const AUTO_PASTE = "onboarding.permissions.autoPaste";
const ADD_STEPS = ["add", "override", "confirm"].map(
  (step) => `${AUTO_PASTE}.steps.${step}`,
);
const FIX_STEPS = ["remove", "addAgain", "override"].map(
  (step) => `${AUTO_PASTE}.limited.${step}`,
);

/** macOS 27.3 and later: what to press in System Settings. */
const OverrideGuide: React.FC<{ limited: boolean; onShow: () => void }> = ({
  limited,
  onShow,
}) => {
  const { t } = useTranslation();
  const show = (
    <TextLink onClick={onShow}>{t(`${AUTO_PASTE}.showSettings`)}</TextLink>
  );
  if (limited)
    return (
      <div className="mt-[12px] rounded-control bg-warning-wash px-[14px] py-[12px]">
        <Steps keys={FIX_STEPS} />
        <div className="mt-[8px]">{show}</div>
      </div>
    );
  return (
    <div className="mt-[12px]">
      <Steps keys={ADD_STEPS} />
      <p className="mt-[12px] mb-[4px] text-small leading-[1.45] text-pretty text-ink-2">
        {t(`${AUTO_PASTE}.reassure`)}
      </p>
      {show}
    </div>
  );
};

interface PermissionsProps {
  permissions: PermissionsState;
  /** In the flow: its place and Back. Standalone (a returning user): neither. */
  progress?: { index: number; count: number };
  onBack?: () => void;
  onContinue: () => void;
  /** Go on without auto-paste. */
  onSkip: () => void;
}

/** Screen 2: microphone, plus Accessibility on macOS, granted in order. */
export const Permissions: React.FC<PermissionsProps> = ({
  permissions,
  progress,
  onBack,
  onContinue,
  onSkip,
}) => {
  const { t } = useTranslation();
  const { welcomeBack, preview, set } = useOnboardingStore();
  const isMac = permissions.platform === "macos";
  const rows = isMac
    ? (["microphone", "accessibility"] as const)
    : (["microphone"] as const);
  const next = rows.find((r) => permissions[r] !== "granted");
  // Asking for the microphone opens the OS settings on Windows, and on macOS
  // once it has asked: then the row says what to turn on there.
  const [micInSettings, setMicInSettings] = useState(false);
  const turnOn = t(
    isMac
      ? "onboarding.permissions.turnOnMac"
      : "onboarding.permissions.turnOnWindows",
  );

  const { protectionOverride, limited, accessibilityAsked } = permissions;
  const skippedBefore = useInputAccessStore((s) => s.skipped);
  const skip = useInputAccessStore((s) => s.skip);
  const [explainSkip, setExplainSkip] = useState(false);
  const pasteGranted = permissions.accessibility === "granted";
  const guiding =
    protectionOverride && !pasteGranted && (accessibilityAsked || limited);
  // The microphone is the one thing Handy can't do without.
  const canSkip =
    isMac && !pasteGranted && permissions.microphone === "granted";

  // System Settings would cover the steps they're reading.
  const floating = guiding && accessibilityAsked && !preview;
  useEffect(() => {
    if (!floating) return;
    commands.floatSetupWindow(true).catch(console.warn);
    return () => {
      commands.floatSetupWindow(false).catch(console.warn);
    };
  }, [floating]);

  const skipAutoPaste = () => {
    setExplainSkip(false);
    if (!preview) skip();
    if (welcomeBack) set({ welcomeBack: false });
    onSkip();
  };

  const relaunchHandy = async () => {
    if (preview) return;
    set({ step: "permissions", welcomeBack: true });
    await relaunch();
  };

  return (
    <OnboardingShell
      progress={progress}
      onBack={onBack}
      hint={
        permissions.allGranted ? (
          ""
        ) : canSkip ? (
          <TextLink
            onClick={() =>
              skippedBefore ? skipAutoPaste() : setExplainSkip(true)
            }
          >
            {t(`${AUTO_PASTE}.skip`)}
          </TextLink>
        ) : (
          t(
            isMac
              ? "onboarding.permissions.hintBoth"
              : "onboarding.permissions.hintMicrophone",
          )
        )
      }
      primary={
        <Button
          variant="primary"
          size="lg"
          disabled={!permissions.allGranted}
          onClick={() => {
            if (welcomeBack) set({ welcomeBack: false });
            onContinue();
          }}
        >
          {t("onboarding.shell.continue")}
        </Button>
      }
    >
      <ScreenMain
        header={
          <ScreenHeader
            above={
              welcomeBack && (
                <div className="flex animate-rise items-center justify-center gap-[10px] text-small font-semibold text-moss">
                  <DoneMark />
                  {t("onboarding.permissions.welcomeBack")}
                </div>
              )
            }
            title={t(
              isMac && permissions.allGranted
                ? "onboarding.permissions.titleDone"
                : isMac
                  ? "onboarding.permissions.titleMac"
                  : "onboarding.permissions.titleWindows",
            )}
            sub={t(
              isMac && permissions.allGranted
                ? "onboarding.permissions.subtitleDone"
                : isMac
                  ? "onboarding.permissions.subtitleMac"
                  : "onboarding.permissions.subtitleWindows",
            )}
          />
        }
      >
        <div className="flex w-full flex-col rounded-panel border border-line-strong px-[22px] py-[4px] text-start">
          <PermissionRow
            icon={<Mic size={20} aria-hidden="true" />}
            title={t("onboarding.permissions.microphone.name")}
            // Settled by then, and the steps below need the room.
            why={guiding ? "" : t("onboarding.permissions.microphone.why")}
            status={permissions.microphone}
            next={next === "microphone"}
            action={t(
              permissions.microphoneAsked && isMac
                ? "onboarding.permissions.openSettings"
                : "onboarding.permissions.allow",
            )}
            instruction={micInSettings ? turnOn : undefined}
            onRequest={() => {
              setMicInSettings(!isMac || permissions.microphoneAsked);
              permissions.requestMicrophone();
            }}
          />
          {isMac && (
            <PermissionRow
              icon={<Keyboard size={20} aria-hidden="true" />}
              title={t(
                protectionOverride
                  ? `${AUTO_PASTE}.name`
                  : "onboarding.permissions.accessibility.name",
              )}
              why={t(
                !guiding
                  ? "onboarding.permissions.accessibility.why"
                  : limited
                    ? `${AUTO_PASTE}.limited.why`
                    : `${AUTO_PASTE}.follow`,
              )}
              status={permissions.accessibility}
              next={next === "accessibility"}
              action={t(
                protectionOverride
                  ? `${AUTO_PASTE}.setUp`
                  : accessibilityAsked
                    ? "onboarding.permissions.openSettings"
                    : "onboarding.permissions.allow",
              )}
              instruction={protectionOverride ? undefined : turnOn}
              problem={
                guiding && limited
                  ? t(`${AUTO_PASTE}.limited.status`)
                  : undefined
              }
              onRequest={permissions.requestAccessibility}
            >
              {guiding && (
                <OverrideGuide
                  limited={limited}
                  onShow={permissions.requestAccessibility}
                />
              )}
            </PermissionRow>
          )}
        </div>
        <SkipAutoPasteDialog
          open={explainSkip}
          onClose={() => setExplainSkip(false)}
          onSkip={skipAutoPaste}
          onSetUp={() => {
            setExplainSkip(false);
            permissions.requestAccessibility();
          }}
        />
        {/* The steps need the height it would hold. */}
        {!guiding && (
          <p
            className={`mt-[18px] mb-0 text-small text-ink-3 ${
              isMac && permissions.accessibility === "granted"
                ? "visible"
                : "invisible"
            }`}
          >
            <Trans
              i18nKey="onboarding.permissions.relaunch"
              components={{ relaunch: <TextLink onClick={relaunchHandy} /> }}
            />
          </p>
        )}
      </ScreenMain>
    </OnboardingShell>
  );
};
