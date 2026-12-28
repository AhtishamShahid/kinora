import TemplatePanel from './components/TemplatePanel'
import { RequireTemplates } from '@/utils/clientRuntime'

export default function Page() {
    return <RequireTemplates><TemplatePanel /></RequireTemplates>
}
