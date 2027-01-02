import React, { useRef } from "react";
import { Trans, useTranslation } from "react-i18next";
import { Button } from "../ui/Button";
import { Dialog } from "../ui/Dialog";

interface SkipAutoPasteDialogProps {
  open: boolean;
  onClose: () => void;
  onSkip: () => void;
  onSetUp: () => void;
}

/** What they give up by skipping, said once. */
export const SkipAutoPasteDialog: React.FC<SkipAutoPasteDialogProps> = ({
  open,
  onClose,
  onSkip,
  onSetUp,
}) => {
  const { t } = useTranslation();
  const setUp = useRef<HTMLButtonElement>(null);
  return (
    <Dialog
      open={open}
      onOpenChange={(next) => !next && onClose()}
      title={t("onboarding.permissions.autoPaste.skipDialog.title")}
      closeLabel={t("common.close")}
      initialFocusRef={setUp}
      className="max-w-md!"
      contentFades={false}
      footer={
        <>
          <Button variant="outline" onClick={onSkip}>
            {t("onboarding.permissions.autoPaste.skipDialog.skip")}
          </Button>
          <button
            ref={setUp}
            type="button"
            onClick={onSetUp}
            className="cursor-pointer rounded-lg border border-background-ui bg-background-ui px-4 py-[5px] text-sm font-medium text-white transition-colors hover:border-background-ui/80 hover:bg-background-ui/80 focus:outline-none focus-visible:ring-2 focus-visible:ring-logo-primary"
          >
            {t("onboarding.permissions.autoPaste.skipDialog.setUp")}
          </button>
        </>
      }
    >
      <div className="grid gap-[10px] text-sm leading-[1.5] text-ink-2">
        <p>{t("onboarding.permissions.autoPaste.skipDialog.best")}</p>
        <p>
          <Trans
            i18nKey="onboarding.permissions.autoPaste.skipDialog.cost"
            components={{ b: <b className="font-semibold text-text" /> }}
          />
        </p>
      </div>
    </Dialog>
  );
};
