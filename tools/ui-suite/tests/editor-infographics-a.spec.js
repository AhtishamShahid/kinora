import { test } from "../lib/harness";
import { insertAndEdit } from "../lib/infographics";

test.use({ server: { name: "editor-infographics-a" } });
insertAndEdit(0, 9);
