export function FlagValues(_props: { values?: Record<string, any> }) {
  return null;
}

export function flag(def: { defaultValue?: any }) {
  return def?.defaultValue;
}

export async function evaluate(_flags: Record<string, any>) {
  return {};
}
