'use client';

import { CLOUD_NAME, CLOUD_PROVIDER } from "@/lib/upstream";
import { useEffect, useState } from 'react';
import { setUserRole, setLLMConfig } from '@/store/slices/userConfig';
import { hasValidLLMConfig, normalizeLLMConfig } from '@/utils/storeHelpers';
import { usePathname, useRouter } from 'next/navigation';
import { useDispatch, useSelector } from 'react-redux';
import { RootState } from '@/store/store';
import { isOllamaModelAvailable } from '@/utils/providerUtils';
import { LLMConfig } from '@/types/llm_config';
import {
  assertBackendReachable,
  getApiUrl,
  isBackendConnectionError,
} from '@/utils/api';
import { notify } from '@/components/ui/sonner';
import { useTranslations } from 'next-intl';

export function ConfigurationLoadingScreen() {
  const t = useTranslations('loading');
  return (
    <main
      aria-busy="true"
      className="fixed inset-0 z-[2147483000] flex items-center justify-center overflow-hidden bg-white"
      role="status"
    >
      <div className="flex flex-col items-center gap-7 whitespace-nowrap text-center">
        <div aria-hidden="true" className="configuration-loader" />
        <p className="font-syne text-[18px] font-normal leading-normal tracking-[-0.54px] text-[#191919]">
          {t("app")}
        </p>
      </div>
    </main>
  );
}

export function ConfigurationInitializer({ children }: { children: React.ReactNode }) {
  const dispatch = useDispatch();
  const role = useSelector((state: RootState) => state.userConfig.role);
  const isAdmin = role === "admin";

  const route = usePathname();
  const isSettingsRoute =
    route === "/settings" || route?.startsWith("/settings/");
  const [isLoading, setIsLoading] = useState(true);
  const router = useRouter();

  // Fetch user config state
  useEffect(() => {
    fetchUserConfigState();
    // Configuration bootstrap runs once. The cloud account is revalidated separately
    // below whenever the user navigates to another application route.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    if (
      role === null ||
      route === '/' ||
      isSettingsRoute
    ) {
      return;
    }

    let cancelled = false;
    let selectedProvider: string | undefined;
    const revalidateProviderConfiguration = async () => {
      try {
        const configResponse = await fetch(
          isAdmin ? '/api/user-config' : '/api/runtime-config',
          {
            cache: 'no-store',
          }
        );
        if (!configResponse.ok) {
          await assertBackendReachable();
          throw new Error(`provider config returned ${configResponse.status}`);
        }

        const payload = await configResponse.json();
        const config = normalizeLLMConfig(
          isAdmin ? payload : (payload.config || {})
        );
        const isConfigured = isAdmin
          ? hasValidLLMConfig(config)
          : Boolean(payload.configured);
        selectedProvider = config.LLM;
        dispatch(setLLMConfig(config));

        // A regular user's runtime config intentionally contains redacted
        // credentials. Trust the server-side validity result instead of
        // trying to validate secrets that the browser is not allowed to see.
        if (!isConfigured) {
          if (!cancelled) {
            notify.warning(
              "Provider setup required",
              isAdmin
                ? "Choose and configure a text provider before opening other pages."
                : "Ask the administrator to configure the AI providers in Settings.",
              { id: "provider-setup-required" }
            );
            if (isAdmin) router.replace('/');
          }
          return;
        }

        if (selectedProvider !== CLOUD_PROVIDER) return;

        const statusResponse = await fetch(
          getApiUrl('/api/v1/auth/cloud/status'),
          { cache: 'no-store', credentials: 'include' }
        );
        if (!statusResponse.ok) {
          await assertBackendReachable();
          throw new Error(`Cloud status returned ${statusResponse.status}`);
        }
        const status = await statusResponse.json() as { linked?: boolean };

        if (!cancelled && !status?.linked) {
          dispatch(setLLMConfig({ ...config, LLM: '' }));
          notify.warning(
            "Provider setup required",
            `${CLOUD_NAME} is disconnected. Choose a text provider to continue.`,
            { id: "provider-setup-required" }
          );
          router.replace('/');
        }
      } catch (error) {
        console.error('Failed to revalidate provider configuration:', error);
        if (!cancelled && isBackendConnectionError(error)) {
          notify.error(
            "Cannot reach backend",
            error.message,
            { id: "backend-unreachable" }
          );
        } else if (!cancelled && selectedProvider === CLOUD_PROVIDER) {
          notify.error(
            `Could not verify ${CLOUD_NAME}`,
            "Your current page has been kept open. Try again after checking the backend service.",
            { id: "cloud-status-unavailable" }
          );
        } else if (!cancelled) {
          notify.error(
            "Could not verify provider settings",
            "Your current page has been kept open. Refresh after checking the backend service.",
            { id: "configuration-unavailable" }
          );
        }
      }
    };

    void revalidateProviderConfiguration();
    return () => {
      cancelled = true;
    };
  }, [role, isAdmin, dispatch, isSettingsRoute, route, router]);

  const setLoadingToFalseAfterNavigatingTo = (pathname: string) => {
    if (window.location.pathname === pathname) {
      setIsLoading(false);
      return;
    }

    const interval = setInterval(() => {
      if (window.location.pathname === pathname) {
        clearInterval(interval);
        setIsLoading(false);
      }
    }, 500);
  }

  const fetchUserConfigState = async () => {
    setIsLoading(true);

    try {
      await assertBackendReachable();
    } catch (error) {
      console.error('Failed to reach the FastAPI backend:', error);
      notify.error(
        "Cannot reach backend",
        error instanceof Error ? error.message : "Check the backend service and try again.",
        { id: "backend-unreachable" }
      );
      setIsLoading(false);
      return;
    }

    let authenticatedRole: "admin" | "user" | null = null;
    try {
      const res = await fetch(getApiUrl('/api/v1/auth/status'), {
        cache: 'no-store', credentials: 'include',
      });
      if (!res.ok) throw new Error(`auth status returned ${res.status}`);
      const data = await res.json();
      if (data.authenticated) {
        authenticatedRole = data.role === 'admin' ? 'admin' : data.role === 'user' ? 'user' : null;
      }
      if (!authenticatedRole) throw new Error('Authenticated role is required');
    } catch (e) {
      console.error('Failed to fetch authenticated role:', e);
      dispatch(setUserRole(null));
      dispatch(setLLMConfig({}));
      notify.error(
        "Could not load configuration",
        "Your current page has been kept open. Refresh after checking the backend service.",
        { id: "configuration-unavailable" }
      );
      setIsLoading(false);
      return;
    }
    dispatch(setUserRole(authenticatedRole));

    if (authenticatedRole === 'admin') {
      let llmConfig: LLMConfig = {};
      try {
        const res = await fetch('/api/user-config');
        if (!res.ok) throw new Error(`user-config returned ${res.status}`);
        llmConfig = await res.json();
      } catch (e) {
        console.error('Failed to fetch user config:', e);
        notify.error(
          "Could not load provider settings",
          "Your current page has been kept open. Refresh after checking the backend service.",
          { id: "configuration-unavailable" }
        );
        setIsLoading(false);
        return;
      }
      llmConfig = normalizeLLMConfig(llmConfig);

      dispatch(setLLMConfig(llmConfig));

      let hasCloud = false;
      if (llmConfig.LLM === CLOUD_PROVIDER) {
        try {
          const response = await fetch(
            getApiUrl('/api/v1/auth/cloud/status'),
            { cache: 'no-store', credentials: 'include' }
          );
          if (!response.ok) {
            await assertBackendReachable();
            throw new Error(`Cloud status returned ${response.status}`);
          }
          const status = await response.json();
          hasCloud = Boolean(status.linked);
        } catch (error) {
          console.error('Failed to fetch cloud status:', error);
          const backendUnavailable = isBackendConnectionError(error);
          notify.error(
            backendUnavailable ? "Cannot reach backend" : `Could not verify ${CLOUD_NAME}`,
            backendUnavailable
              ? error.message
              : "Your current page has been kept open. Refresh after checking the backend service.",
            { id: backendUnavailable ? "backend-unreachable" : "cloud-status-unavailable" }
          );
          setIsLoading(false);
          return;
        }
      }
      const isValid = hasValidLLMConfig(llmConfig) &&
        (llmConfig.LLM !== CLOUD_PROVIDER || hasCloud);
      if (isValid) {
        // Check if the selected Ollama model is pulled
        if (llmConfig.LLM === 'ollama' && llmConfig.OLLAMA_MODEL) {
          let isAvailable = false;
          try {
            isAvailable = await isOllamaModelAvailable(
              llmConfig.OLLAMA_MODEL,
              llmConfig.OLLAMA_URL
            );
          } catch (error) {
            const backendUnavailable = isBackendConnectionError(error);
            notify.error(
              backendUnavailable ? "Cannot reach backend" : "Could not connect to Ollama",
              error instanceof Error ? error.message : "Check the Ollama URL and try again.",
              { id: backendUnavailable ? "backend-unreachable" : "ollama-unreachable" }
            );
            setIsLoading(false);
            return;
          }
          if (!isAvailable) {
            router.push('/');
            setLoadingToFalseAfterNavigatingTo('/');
            return;
          }
        }
        if (route === '/') {
          router.push('/upload');
          setLoadingToFalseAfterNavigatingTo('/upload');
        } else {
          setIsLoading(false);
        }
      } else if (
        route !== '/' &&
        !isSettingsRoute
      ) {
        router.push('/');
        setLoadingToFalseAfterNavigatingTo('/');
      } else {
        setIsLoading(false);
      }
    } else {
      try {
        const res = await fetch("/api/runtime-config", {
          cache: "no-store",
        });
        if (!res.ok) throw new Error(`runtime-config returned ${res.status}`);
        const runtime = await res.json();
        const runtimeConfig = normalizeLLMConfig(
          (runtime.config || {}) as LLMConfig
        );
        dispatch(setLLMConfig(runtimeConfig));
        if (!runtime.configured) {
          notify.error(
            "Instance not configured",
            "Ask the administrator to configure the AI providers in Settings."
          );
          setIsLoading(false);
          return;
        }
      } catch (error) {
        console.error("Failed to fetch runtime configuration:", error);
        notify.error(
          "Could not load provider settings",
          "Your current page has been kept open. Refresh after checking the backend service.",
          { id: "configuration-unavailable" }
        );
        setIsLoading(false);
        return;
      }
      if (route === '/') {
        router.push('/upload');
        setLoadingToFalseAfterNavigatingTo('/upload');
      } else {
        setIsLoading(false);
      }
    }
  }

  if (isLoading) {
    return <ConfigurationLoadingScreen />;
  }

  return children;
}
