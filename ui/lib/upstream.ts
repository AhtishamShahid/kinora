/**
 * Kinora began as a rewrite of Presenton. What still has that name is here: names inside saved decks and
 * settings, which must stay readable, and Presenton's own service.
 */

/** The provider's identifier in saved settings, and what people call the service. */
export const CLOUD_PROVIDER = "presenton";
export const CLOUD_NAME = "Presenton Cloud";
/** Who made the decks of the service's gallery that name nobody. */
export const GALLERY_AUTHOR = "Presenton";
export const HELP_URL = "https://docs.presenton.ai/help";
/** The last version that opens decks of format 1. */
export const LEGACY_RELEASE_URL = "https://presenton.ai/download";

/** Fields in saved decks and templates. */
export const MANUAL_POSITION = "__presenton_manual_position";
export const OFFSET = "__presenton_offset";
export const CHILD_OFFSETS = "__presenton_child_offsets";
export const UNGROUPED = "__presenton_ungrouped";
export const ITEMS_UNGROUPED = "__presenton_items_ungrouped";

/** Keeps what the browser remembered (chats of decks, hints already seen) under the new names. */
export function renameStoredKeys(storage: Storage) {
  for (const key of Object.keys(storage).filter((k) => /^presenton[:_]/.test(k))) {
    const name = key.replace("presenton", "kinora");
    if (storage.getItem(name) === null) storage.setItem(name, storage.getItem(key)!);
    storage.removeItem(key);
  }
}
