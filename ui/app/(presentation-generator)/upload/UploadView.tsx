"use client";

import { useTranslations } from "next-intl";

import UploadPage from "./components/UploadPage";
import GenerateHeader from "./components/GenerateHeader";
import { communityEnabled, generationMode } from "@/utils/clientRuntime";

const UploadView = () => {
  const t = useTranslations("upload");

  return (
    <div className="relative flex min-h-dvh flex-col">
      <GenerateHeader />
      <main className="flex flex-1 flex-col pb-10 pt-[46px]">
        <div className="motion-enter mb-7 flex flex-col items-center justify-center gap-1.5 px-4 text-center">
          <h1 className="font-syne text-[36px] font-medium leading-normal tracking-[-0.58px] text-[#101323] sm:text-[48px] lg:text-[58px] lg:leading-[70px]">
            {t("heroTitle")}
          </h1>
          <p className="max-w-[609px] font-syne text-base leading-[1.4] tracking-[0.2px] text-[#101323CC] sm:text-xl">{t("heroSubtitle")}</p>
        </div>

        <UploadPage
          communityEnabled={communityEnabled()}
          presentationGenerationMode={generationMode()}
        />
      </main>
    </div>
  );
};

export default UploadView;
