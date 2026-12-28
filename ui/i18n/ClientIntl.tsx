"use client";

import { IntlProvider } from "use-intl/react";
import { createContext, useCallback, useContext, useState, type ReactNode } from "react";
import { AppDirectionProvider } from "@/components/AppDirectionProvider";
import { LOCALE_COOKIE, getLocaleDir, resolveLocale, type AppLocale } from "./config";
import { getMessages, type Messages } from "./messages";

type State = { locale: AppLocale; messages: Messages };

function chosenLocale(): AppLocale {
  const cookie = document.cookie.match(new RegExp(`(?:^|; )${LOCALE_COOKIE}=([^;]*)`))?.[1];
  return resolveLocale(cookie, navigator.languages.join(","));
}

/** Picks the language as upstream's server does, sets `lang` and `dir`, loads its messages. */
export async function loadLocale(): Promise<State> {
  const locale = chosenLocale();
  document.documentElement.lang = locale;
  document.documentElement.dir = getLocaleDir(locale);
  return { locale, messages: await getMessages(locale) };
}

const ChangeContext = createContext<() => Promise<void>>(async () => {});
/** To be called after the locale cookie has changed. */
export const useLocaleChange = () => useContext(ChangeContext);

const timeZone = Intl.DateTimeFormat().resolvedOptions().timeZone;

export function ClientIntl({ initial, children }: { initial: State; children: ReactNode }) {
  const [state, setState] = useState(initial);
  const change = useCallback(async () => setState(await loadLocale()), []);
  return (
    <IntlProvider locale={state.locale} messages={state.messages} timeZone={timeZone}>
      <AppDirectionProvider dir={getLocaleDir(state.locale)}>
        <ChangeContext.Provider value={change}>{children}</ChangeContext.Provider>
      </AppDirectionProvider>
    </IntlProvider>
  );
}
