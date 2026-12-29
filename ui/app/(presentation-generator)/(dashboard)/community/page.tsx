import type { Metadata } from "next";
import { notFound } from "next/navigation";

import { communityEnabled } from "@/utils/clientRuntime";
import CommunityPage from "./components/CommunityPage";

export const metadata: Metadata = {
  title: "Community | Kinora",
};

export default function Page() {
  if (!communityEnabled()) {
    notFound();
  }

  return <CommunityPage />;
}
