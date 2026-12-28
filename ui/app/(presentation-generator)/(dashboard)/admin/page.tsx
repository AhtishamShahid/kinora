import { RequireAdmin } from "@/utils/clientRuntime";
import AdminPanel from "./AdminPanel";

export const metadata = {
  title: "Admin | Presenton",
};

export default function AdminPage() {
  return <RequireAdmin><AdminPanel /></RequireAdmin>;
}
