import { test } from "../lib/harness";
import { insertAndEdit } from "../lib/infographics";

test.use({ server: { name: "editor-infographics-b" } });
insertAndEdit(9, 18);
