// Types whose value is not text a person types.
const NOT_TYPED = new Set([
  "hidden",
  "checkbox",
  "radio",
  "file",
  "submit",
  "reset",
  "button",
  "image",
  "range",
  "color",
]);

/**
 * Hands React the text typed into server-rendered fields before it hydrated
 * them. React leaves that text in the element while the component's state
 * keeps the rendered value, and its next render puts the rendered value
 * back: the text vanishes, or a submit sees an empty field that looks
 * filled. Hydration makes each control's default its rendered value, so a
 * control whose value differs from its default was typed into. Setting the
 * default through React's value tracker, then the typed text past it, makes
 * the input event that follows read as a change, which reaches the field's
 * own onChange as if the person had typed it now.
 */
export function replayTypedInput(root: ParentNode = document) {
  for (const control of root.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input, textarea")) {
    if (control instanceof HTMLInputElement && NOT_TYPED.has(control.type)) continue;
    if (control.value === control.defaultValue) continue;
    const setNative = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(control), "value")?.set;
    if (!setNative) continue;
    const typed = control.value;
    control.value = control.defaultValue;
    setNative.call(control, typed);
    control.dispatchEvent(new Event("input", { bubbles: true }));
  }
}
