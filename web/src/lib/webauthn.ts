/**
 * Passkey ceremonies in the browser. The server sends options in
 * WebAuthn's JSON form and takes the credential back as its `toJSON()`;
 * browsers without the JSON helpers get the same through the decoding
 * here.
 */

type Json = Record<string, unknown>;

function fromBase64Url(text: string): ArrayBuffer {
  const base64 = text
    .replace(/-/g, "+")
    .replace(/_/g, "/")
    .padEnd(Math.ceil(text.length / 4) * 4, "=");
  const bytes = Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
  return bytes.buffer;
}

function toBase64Url(buffer: ArrayBuffer | ArrayBufferView | null | undefined): string | undefined {
  if (!buffer) return undefined;
  const bytes = buffer instanceof ArrayBuffer ? new Uint8Array(buffer) : new Uint8Array(buffer.buffer);
  let text = "";
  for (const byte of bytes) text += String.fromCharCode(byte);
  return btoa(text).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

const optionsOf = (options: unknown): Json => {
  const given = options as Json;
  return (given.publicKey as Json | undefined) ?? given;
};

type JsonCapable = typeof PublicKeyCredential & {
  parseCreationOptionsFromJSON?: (options: Json) => PublicKeyCredentialCreationOptions;
  parseRequestOptionsFromJSON?: (options: Json) => PublicKeyCredentialRequestOptions;
};

function withIds(list: unknown): PublicKeyCredentialDescriptor[] | undefined {
  if (!Array.isArray(list)) return undefined;
  return list.map((descriptor: Json) => ({
    ...(descriptor as unknown as PublicKeyCredentialDescriptor),
    id: fromBase64Url(descriptor.id as string),
  }));
}

function creationOptions(options: Json): PublicKeyCredentialCreationOptions {
  const parse = (PublicKeyCredential as JsonCapable).parseCreationOptionsFromJSON;
  if (parse) return parse(options);
  const user = options.user as Json;
  return {
    ...(options as unknown as PublicKeyCredentialCreationOptions),
    challenge: fromBase64Url(options.challenge as string),
    user: { ...(user as unknown as PublicKeyCredentialUserEntity), id: fromBase64Url(user.id as string) },
    excludeCredentials: withIds(options.excludeCredentials),
  };
}

function requestOptions(options: Json): PublicKeyCredentialRequestOptions {
  const parse = (PublicKeyCredential as JsonCapable).parseRequestOptionsFromJSON;
  if (parse) return parse(options);
  return {
    ...(options as unknown as PublicKeyCredentialRequestOptions),
    challenge: fromBase64Url(options.challenge as string),
    allowCredentials: withIds(options.allowCredentials),
  };
}

function credentialJson(credential: PublicKeyCredential): Json {
  const own = credential as PublicKeyCredential & { toJSON?: () => unknown };
  if (typeof own.toJSON === "function") return own.toJSON() as unknown as Json;
  const response = credential.response as AuthenticatorAttestationResponse & AuthenticatorAssertionResponse;
  return {
    id: credential.id,
    rawId: toBase64Url(credential.rawId),
    type: credential.type,
    authenticatorAttachment: credential.authenticatorAttachment ?? undefined,
    clientExtensionResults: credential.getClientExtensionResults(),
    response: {
      clientDataJSON: toBase64Url(response.clientDataJSON),
      attestationObject: toBase64Url(response.attestationObject),
      transports: typeof response.getTransports === "function" ? response.getTransports() : undefined,
      authenticatorData: toBase64Url(response.authenticatorData),
      signature: toBase64Url(response.signature),
      userHandle: toBase64Url(response.userHandle),
    },
  };
}

/** Whether this browser can hold passkeys at all. */
export const passkeysSupported = () => typeof window !== "undefined" && "PublicKeyCredential" in window;

/** Makes a passkey from the server's creation options, answering it as JSON. */
export async function createPasskey(options: unknown): Promise<Json> {
  const credential = await navigator.credentials.create({ publicKey: creationOptions(optionsOf(options)) });
  if (!credential) throw new Error("No passkey was made.");
  return credentialJson(credential as PublicKeyCredential);
}

/** Asks for a passkey with the server's request options, answering it as JSON. */
export async function getPasskey(options: unknown): Promise<Json> {
  const credential = await navigator.credentials.get({ publicKey: requestOptions(optionsOf(options)) });
  if (!credential) throw new Error("No passkey was offered.");
  return credentialJson(credential as PublicKeyCredential);
}

/** A ceremony the person dismissed, as browsers report it. */
export const dismissed = (error: unknown) =>
  error instanceof DOMException && (error.name === "NotAllowedError" || error.name === "AbortError");
