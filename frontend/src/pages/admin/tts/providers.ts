import type { TtsProvider } from "@/types/tts";

export const PROVIDER_NAMES: Record<TtsProvider, string> = {
  elevenlabs: "ElevenLabs",
  edge: "Edge TTS",
  gtts: "gTTS",
};

export const PROVIDERS = Object.keys(PROVIDER_NAMES) as TtsProvider[];
