import type { AuthResponse } from "@/types";

/** `challenge` stands for the right password while a code is still missing. */
export type LoginResponse = AuthResponse | { two_factor_required: true; challenge: string };

export interface TwoFactorStatus {
  enabled: boolean;
  recovery_codes_left: number;
}

export interface TwoFactorSetup {
  /** Base32, for typing it into the app by hand. */
  secret: string;
  /** `otpauth://` address, the content of the QR code. */
  uri: string;
}

export interface RecoveryCodes {
  recovery_codes: string[];
}

/** Every session ends when it is turned on; this one continues with new tokens. */
export type TwoFactorEnabled = AuthResponse & RecoveryCodes;
