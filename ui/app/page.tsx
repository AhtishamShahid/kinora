"use client";

import AuthGate from "@/components/Auth/AuthGate";
import Home from "@/components/Home";
import { ConfigurationInitializer, ConfigurationLoadingScreen } from "./ConfigurationInitializer";
import { useAuthStatus } from "@/utils/clientRuntime";

const Page = () => {
    const status = useAuthStatus();
    if (!status) return <ConfigurationLoadingScreen />;
    if (status.configured && status.authenticated) {
        return (
            <ConfigurationInitializer>
                <Home />
            </ConfigurationInitializer>
        );
    }

    return <AuthGate />;
};

export default Page;
