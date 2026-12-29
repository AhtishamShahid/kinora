import type { PresentationData } from "@/store/slices/presentationGeneration";
import {
  type AutoSaveSnapshot,
  createAutoSaveSnapshot,
  createPresentationUpdatePayload,
  fingerprintValue,
  getAutoSaveChanges,
} from "./autoSaveDiff";

export type AutoSaveState = "saved" | "saving" | "failed";

export interface AutoSaveApi {
  updatePresentationContent(body: unknown): Promise<unknown>;
  updatePresentationSlide(slide: any): Promise<unknown>;
}

const RETRY_MS = [2_000, 5_000, 15_000, 30_000];
/** Edits can go on while a save runs; a flush follows them this many times. */
const MAX_ROUNDS = 5;

/** Savers with something still to save, those of closed editors included. */
const unfinished = new Set<AutoSaver>();

/**
 * Finishes the saves of editors that were just closed, so that a page that loads the deck again
 * does not get its old version. `presentationId` also ends the retries of a save that fails.
 */
export async function finishClosedSaves(presentationId?: string): Promise<void> {
  await Promise.all(
    [...unfinished]
      .filter((saver) => saver.closed)
      .map(async (saver) => {
        const saved = await saver.flush();
        if (!saved && presentationId === saver.presentationId) saver.abandon();
      }),
  );
}

/** Sends the changes of one open deck: debounced, one request at a time, repeated until they succeed. */
export class AutoSaver {
  closed = false;
  private acknowledged: AutoSaveSnapshot | null = null;
  private data: PresentationData | null = null;
  private running: Promise<boolean> | null = null;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private failures = 0;

  constructor(
    private readonly api: AutoSaveApi,
    private readonly onState: (state: AutoSaveState, afterFailure: boolean) => void,
  ) {}

  get presentationId() {
    return this.acknowledged?.presentationId;
  }

  /** The deck as the editor shows it now. */
  update(data: PresentationData) {
    this.data = data;
  }

  /** The server has this version. */
  acknowledge(data: PresentationData) {
    this.data = data;
    this.acknowledged = createAutoSaveSnapshot(data);
    this.settled();
  }

  /** The version the server has, as far as this editor knows. */
  get saved() {
    return this.acknowledged;
  }

  hasChanges(): boolean {
    if (!this.data || this.acknowledged?.presentationId !== this.data.id) return false;
    const changes = getAutoSaveChanges(this.acknowledged, this.data);
    return changes.structuralChange || changes.metadataChanged || changes.changedSlides.length > 0;
  }

  schedule(delay: number) {
    clearTimeout(this.timer);
    unfinished.add(this);
    this.timer = setTimeout(() => void this.flush(), delay);
  }

  pause() {
    clearTimeout(this.timer);
  }

  /** Saves everything now. False when a change could not be saved (it is tried again later). */
  async flush(): Promise<boolean> {
    clearTimeout(this.timer);
    for (let round = 0; round < MAX_ROUNDS; round += 1) {
      if (this.running) await this.running;
      if (this.running) continue; // another flush was faster
      if (!this.hasChanges()) {
        this.settled();
        return true;
      }
      this.running = this.save(this.data!);
      const saved = await this.running;
      if (!saved) return false;
    }
    if (!this.hasChanges()) return true;
    this.schedule(250);
    return false;
  }

  /** The editor goes away; what is not saved yet still is. */
  close() {
    this.closed = true;
    void this.flush();
  }

  abandon() {
    clearTimeout(this.timer);
    this.data = null;
    unfinished.delete(this);
  }

  private settled() {
    clearTimeout(this.timer);
    unfinished.delete(this);
    const afterFailure = this.failures > 0;
    this.failures = 0;
    if (afterFailure) this.onState("saved", true);
  }

  private async save(data: PresentationData): Promise<boolean> {
    const before = this.acknowledged!;
    unfinished.add(this);
    this.onState("saving", this.failures > 0);
    // A deck loaded from the server meanwhile is the newer truth.
    const acknowledge = (snapshot: AutoSaveSnapshot, previous: AutoSaveSnapshot) => {
      if (this.acknowledged === previous) this.acknowledged = snapshot;
      return snapshot;
    };
    try {
      const changes = getAutoSaveChanges(before, data);
      if (changes.structuralChange) {
        // Serialize once after the debounce window. The API accepts the
        // serialized body and avoids a second whole-deck stringify.
        await this.api.updatePresentationContent(
          JSON.stringify(createPresentationUpdatePayload(data)),
        );
        acknowledge(createAutoSaveSnapshot(data), before);
      } else {
        let current = before;
        let failed = false;
        let firstError: unknown;
        const attempt = async (send: () => Promise<unknown>, done: () => Partial<AutoSaveSnapshot>) => {
          try {
            await send();
            current = acknowledge({ ...current, ...done() }, current);
          } catch (error) {
            if (!failed) firstError = error;
            failed = true;
          }
        };
        if (changes.metadataChanged) {
          await attempt(
            () => this.api.updatePresentationContent({ id: data.id, title: data.title }),
            () => ({ metadataFingerprint: fingerprintValue({ title: data.title }) }),
          );
        }
        for (const slide of changes.changedSlides) {
          if (!this.data) break; // abandoned
          await attempt(
            () => this.api.updatePresentationSlide(slide),
            () => ({
              slideFingerprints: { ...current.slideFingerprints, [slide.id]: fingerprintValue(slide) },
            }),
          );
        }
        if (failed) throw firstError;
      }
      this.running = null;
      this.onState("saved", this.failures > 0);
      this.failures = 0;
      return true;
    } catch (error) {
      console.error("Auto-save failed:", error);
      this.running = null;
      if (this.data) this.schedule(RETRY_MS[Math.min(this.failures, RETRY_MS.length - 1)]);
      this.failures += 1;
      this.onState("failed", this.failures > 1);
      return false;
    }
  }
}
