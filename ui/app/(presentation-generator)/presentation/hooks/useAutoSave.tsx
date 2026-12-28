'use client'
import { useCallback, useEffect, useRef, useState } from 'react';
import { useTranslations } from 'next-intl';
import { useDispatch, useSelector, useStore } from 'react-redux';
import { notify } from '@/components/ui/sonner';
import { RootState } from '@/store/store';
import { PresentationGenerationApi } from '../../services/api/presentation-generation';
import { addToHistory } from '@/store/slices/undoRedoSlice';
import { AutoSaver, COMMIT_EDITS_EVENT } from '../utils/autoSaver';

interface UseAutoSaveOptions {
    debounceMs?: number;
    /** Paused while the chat assistant works on the deck. */
    enabled?: boolean;
}

const TOAST = 'autosave';

export const useAutoSave = ({
    debounceMs = 1000,
    enabled = true,
}: UseAutoSaveOptions = {}) => {
    const t = useTranslations('editor.autosave');
    const dispatch = useDispatch();
    const store = useStore<RootState>();
    const { presentationData, isStreaming, isLoading, isLayoutLoading } = useSelector(
        (state: RootState) => state.presentationGeneration
    );
    const [isSaving, setIsSaving] = useState(false);
    const [saveFailed, setSaveFailed] = useState(false);

    const tRef = useRef(t);
    tRef.current = t;
    const saverRef = useRef<AutoSaver | null>(null);
    saverRef.current ??= new AutoSaver(PresentationGenerationApi, (state, afterFailure) => {
        setIsSaving(state === 'saving');
        if (state === 'failed') {
            setSaveFailed(true);
            if (!afterFailure) {
                notify.error(tRef.current('failed'), tRef.current('failedHint'), { id: TOAST, duration: Infinity });
            }
        } else if (state === 'saved') {
            setSaveFailed(false);
            if (afterFailure) notify.success(tRef.current('saved'), undefined, { id: TOAST, duration: 4000 });
        }
    });
    const saver = saverRef.current;

    // What the server sends or streams is saved already.
    const hydrating = Boolean(isStreaming || isLoading || isLayoutLoading);
    const hydratedRef = useRef(true);

    const readStore = useCallback(() => {
        window.dispatchEvent(new Event(COMMIT_EDITS_EVENT));
        const current = store.getState().presentationGeneration.presentationData;
        if (current && current.id === (saver.presentationId ?? current.id)) saver.update(current);
        return current;
    }, [saver, store]);

    /** Saves the edits made so far; false when that failed. */
    const flush = useCallback(async () => {
        const state = store.getState().presentationGeneration;
        if (state.isStreaming || state.isLoading) return true;
        readStore();
        return saver.flush();
    }, [readStore, saver, store]);

    /** The deck in the store was just loaded from the server. */
    const acknowledge = useCallback(() => {
        const current = readStore();
        if (current) saver.acknowledge(current);
    }, [readStore, saver]);

    useEffect(() => {
        if (!presentationData) return;

        if (hydrating) {
            hydratedRef.current = true;
            saver.acknowledge(presentationData);
            return;
        }

        if (enabled) {
            // History is updated immediately from immutable Redux snapshots. It is
            // independent from network debounce, so even the first edit can undo.
            dispatch(addToHistory({
                slides: presentationData.slides,
                actionType: "AUTO_SAVE"
            }));
        }

        if (hydratedRef.current || saver.presentationId !== presentationData.id) {
            // The final streaming/loading payload can land in the same render
            // that ends the streaming, so the first version after it is saved too.
            hydratedRef.current = false;
            saver.acknowledge(presentationData);
            return;
        }

        saver.update(presentationData);
        // Upstream took edits made during a chat answer for saved; here they wait.
        if (enabled) saver.schedule(debounceMs);
        else saver.pause();
    }, [presentationData, hydrating, enabled, debounceMs, dispatch, saver]);

    useEffect(() => {
        saver.closed = false;
        const onBeforeUnload = (event: BeforeUnloadEvent) => {
            readStore();
            if (!saver.hasChanges()) return;
            void saver.flush();
            event.preventDefault();
        };
        const onHide = () => {
            if (document.visibilityState === 'hidden') void flush();
        };
        const onOnline = () => void flush();
        window.addEventListener('beforeunload', onBeforeUnload);
        document.addEventListener('visibilitychange', onHide);
        window.addEventListener('online', onOnline);
        return () => {
            window.removeEventListener('beforeunload', onBeforeUnload);
            document.removeEventListener('visibilitychange', onHide);
            window.removeEventListener('online', onOnline);
            readStore();
            saver.close();
        };
    }, [flush, readStore, saver]);

    return { isSaving, saveFailed, flush, acknowledge };
};
