"use client";

import { useRouter } from "next/navigation";
import { useEffect, useState, type ReactNode } from "react";
import { ConfigurationLoadingScreen } from "@/app/ConfigurationInitializer";
import { isAuthDisabled } from "@/utils/auth";
import { normalizePresentationGenerationMode } from "@/utils/presentationGenerationMode";
import { isCommunityEnabled } from "@/utils/community";

/** Browser versions of what upstream's server components did (session guards, env reads). */

export type AuthStatus = {
  configured: boolean;
  authenticated: boolean;
  username: string | null;
  role: "admin" | "user" | null;
  available: boolean;
};

let early: Promise<AuthStatus> | undefined;
/** Asks while the page's code still loads; the first `getAuthStatus` takes the answer. */
export function prefetchAuthStatus() {
  early = fetchAuthStatus();
}

export function getAuthStatus(): Promise<AuthStatus> {
  const status = early ?? fetchAuthStatus();
  early = undefined;
  return status;
}

async function fetchAuthStatus(): Promise<AuthStatus> {
  if (isAuthDisabled()) {
    return { configured: true, authenticated: true, username: "electron", role: "admin", available: true };
  }
  const failed = { configured: true, authenticated: false, username: null, role: null, available: false };
  try {
    const response = await fetch("/api/v1/auth/status", { cache: "no-store" });
    return response.ok ? { ...failed, ...(await response.json()), available: true } : failed;
  } catch {
    return failed;
  }
}

export function useAuthStatus(): AuthStatus | null {
  const [status, setStatus] = useState<AuthStatus | null>(null);
  useEffect(() => {
    void getAuthStatus().then(setStatus);
  }, []);
  return status;
}

export function generationMode() {
  return normalizePresentationGenerationMode(window.env?.PRESENTATION_GENERATION_MODE);
}

export function communityEnabled() {
  return isCommunityEnabled(window.env?.PRESENTON_COMMUNITY_ENABLED);
}

/** Renders the children, or goes to `to` when it is set. `undefined`: not known yet (`pending` shows). */
function RedirectUnless({ to, pending = null, children }: {
  to: string | null | undefined;
  pending?: ReactNode;
  children: ReactNode;
}) {
  const router = useRouter();
  useEffect(() => {
    if (to) router.replace(to);
  }, [to, router]);
  return to === null ? children : to === undefined ? pending : null;
}

export function RequireSession({ children }: { children: ReactNode }) {
  const s = useAuthStatus();
  const to = s && (!s.available || !s.configured ? "/" : s.authenticated ? null : "/?reason=unauthorized");
  return (
    <RedirectUnless to={s ? to : undefined} pending={<ConfigurationLoadingScreen />}>
      {children}
    </RedirectUnless>
  );
}

export function RequireAdmin({ children }: { children: ReactNode }) {
  const s = useAuthStatus();
  const to = isAuthDisabled()
    ? "/settings"
    : s && (!s.available || !s.authenticated ? "/?reason=unauthorized" : s.role === "admin" ? null : "/dashboard");
  return <RedirectUnless to={s ? to : undefined}>{children}</RedirectUnless>;
}

export function RequireTemplates({ children }: { children: ReactNode }) {
  return <RedirectUnless to={generationMode() === "smart" ? "/dashboard" : null}>{children}</RedirectUnless>;
}
