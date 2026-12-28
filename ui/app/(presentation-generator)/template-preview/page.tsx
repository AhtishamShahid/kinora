import React, { Suspense } from "react";
import { Loader2 } from "lucide-react";
import TemplatePreviewClient from "./components/TemplatePreviewClient";
import { RequireTemplates } from "@/utils/clientRuntime";

const TemplatePreviewPage = () => {
  return (
    <RequireTemplates><Suspense
      fallback={
        <div className="min-h-screen bg-gray-50 flex items-center justify-center">
          <Loader2 className="w-8 h-8 animate-spin text-blue-600" />
        </div>
      }
    >
      <TemplatePreviewClient />
    </Suspense></RequireTemplates>
  );
};

export default TemplatePreviewPage;
