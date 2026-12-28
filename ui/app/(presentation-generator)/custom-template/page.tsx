import CustomTemplatePage from "./CustomTemplatePage";
import { RequireTemplates } from "@/utils/clientRuntime";

export default function Page() {
    return <RequireTemplates><CustomTemplatePage /></RequireTemplates>;
}
