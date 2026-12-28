import React from "react";

import { RequireSession } from "@/utils/clientRuntime";
import { ConfigurationInitializer } from "../ConfigurationInitializer";

export default function Layout({ children }: { children: React.ReactNode }) {
  return (
    <div>
      <RequireSession>
        <ConfigurationInitializer>{children}</ConfigurationInitializer>
      </RequireSession>
    </div>
  );
}
