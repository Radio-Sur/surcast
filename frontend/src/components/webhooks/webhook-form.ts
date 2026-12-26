import type { SaveWebhook, SaveWebhookConfig, Webhook, WebhookEvent, WebhookKind } from "@/types/webhooks";

type Field = Required<SaveWebhookConfig>;

export interface WebhookForm extends Field {
  name: string;
  kind: WebhookKind;
  events: WebhookEvent[];
  message: string;
  /** Stops signing; an empty key alone keeps the stored one. */
  removeSecret: boolean;
}

/** Stored values the backend does not reveal. */
const HIDDEN: Record<WebhookKind, (keyof Field)[]> = {
  generic: ["secret"],
  discord: ["url"],
  slack: ["url"],
  telegram: ["token"],
  tunein: ["partner_key"],
};

const FIELDS: Record<WebhookKind, (keyof Field)[]> = {
  generic: ["url", "secret"],
  discord: ["url"],
  slack: ["url"],
  telegram: ["token", "chat_id"],
  tunein: ["partner_id", "partner_key", "station_key_id"],
};

const WEB_ADDRESS = /^https?:\/\/[^\s/]+/i;
const PATTERNS: Partial<Record<keyof Field, RegExp>> = {
  url: WEB_ADDRESS,
  token: /^\d+:[\w-]+$/,
  chat_id: /^(-?\d+|@\w+)$/,
  station_key_id: /^s\d+$/,
};

export const isChat = (kind: WebhookKind) => kind === "discord" || kind === "slack" || kind === "telegram";

export function toForm(webhook: Webhook | null): WebhookForm {
  const empty: WebhookForm = {
    name: "",
    kind: "discord",
    events: ["song.changed"],
    message: "",
    removeSecret: false,
    url: "",
    secret: "",
    chat_id: "",
    token: "",
    partner_id: "",
    partner_key: "",
    station_key_id: "",
  };
  if (!webhook) return empty;
  const { name, kind, events, message } = webhook;
  const form = { ...empty, name, kind, events, message };
  switch (webhook.kind) {
    case "generic":
      return { ...form, url: webhook.config.url };
    case "telegram":
      return { ...form, chat_id: webhook.config.chat_id };
    case "tunein":
      return { ...form, partner_id: webhook.config.partner_id, station_key_id: webhook.config.station_key_id };
    default:
      return form;
  }
}

/** Whether what was typed cannot be right. Says nothing about empty fields. */
export function isMistyped(form: WebhookForm, field: keyof Field): boolean {
  const value = form[field].trim();
  return value !== "" && PATTERNS[field]?.test(value) === false;
}

/** `isNew`: nothing is stored yet, so hidden values are required too. */
export function isComplete(form: WebhookForm, isNew: boolean): boolean {
  const usable = (field: keyof Field) => {
    if (form[field].trim() === "") return field === "secret" || (!isNew && HIDDEN[form.kind].includes(field));
    return !isMistyped(form, field);
  };
  return form.name.trim() !== "" && form.events.length > 0 && FIELDS[form.kind].every(usable);
}

export function toRequest(form: WebhookForm): SaveWebhook {
  const config: SaveWebhookConfig = {};
  for (const field of FIELDS[form.kind]) {
    const value = form[field].trim();
    if (value !== "" || !HIDDEN[form.kind].includes(field)) config[field] = value;
  }
  if (form.kind === "generic" && form.removeSecret) config.secret = "";
  return {
    name: form.name.trim(),
    kind: form.kind,
    events: form.kind === "tunein" ? ["song.changed"] : form.events,
    config,
    message: isChat(form.kind) ? form.message.trim() : "",
  };
}
