"use client";

import SettingPage from "./SettingPage";
import UserAccountSettings from "./UserAccountSettings";
import { isAuthDisabled } from "@/utils/auth";
import { useAuthStatus } from "@/utils/clientRuntime";
import { getSettingsView } from "@/utils/settingsAccess";

export default function SettingsView() {
  const status = useAuthStatus();
  if (!status) return null;
  return getSettingsView(status.role) === "admin"
    ? <SettingPage authDisabled={isAuthDisabled()} />
    : <UserAccountSettings username={status.username ?? "User"} />;
}
