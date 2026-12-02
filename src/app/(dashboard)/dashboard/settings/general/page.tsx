"use client";

import dynamic from "next/dynamic";
import { useTranslations } from "next-intl";
import { PageHeader } from "@omniroute/ui-kit/page-header";

const StoragePanelLoading = () => (
  <div
    className="rounded-lg border border-border/60 p-6 text-sm text-muted-foreground"
    role="status"
    aria-live="polite"
  >
    Loading storage tools…
  </div>
);

// These panels pull in backup, filesystem, database settings and transfer UI.
// They are only needed on Settings > General, so keep them out of the main
// dashboard/server render graph and load their client chunks on this route.
const SystemStorageTab = dynamic(() => import("../components/SystemStorageTab"), {
  ssr: false,
  loading: StoragePanelLoading,
});

const StorageIntegrityCheckControl = dynamic(
  () => import("../components/StorageIntegrityCheckControl"),
  {
    ssr: false,
    loading: StoragePanelLoading,
  }
);

export default function SettingsStoragePage() {
  const tSidebar = useTranslations("sidebar");
  return (
    <div className="space-y-6">
      <PageHeader
        compact
        title={tSidebar("settingsGeneral")}
        description={tSidebar("settingsGeneralSubtitle")}
      />
      <StorageIntegrityCheckControl />
      <SystemStorageTab />
    </div>
  );
}
