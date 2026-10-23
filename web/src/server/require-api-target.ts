import { definePlugin } from "nitro";
import { requireApiTarget } from "./api-target";

export default definePlugin(() => {
  const target = requireApiTarget();
  try {
    new URL(target);
  } catch {
    throw new Error(`FERRICHECK_API_URL is not a URL: ${target}`);
  }
  console.log(`[ferricheck] control plane: ${target}`);
});
