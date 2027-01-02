/** A graphics card's name without the maker and the family: "RTX 4060 Ti", "B580". Graphics in a processor
 *  often have no model of their own, and "Graphics" alone names nothing beside other cards: those keep the
 *  family ("Radeon Graphics"), or the maker where there is no family either ("Intel Graphics"). */
export function gpuShort(n: string) {
  const full = n.replace(/\((TM|R)\)|™|®/gi, "").replace(/\s+/g, " ").trim();
  const family = full.replace(/^(NVIDIA|AMD|Intel)\s+/i, "");
  const model = family.replace(/^(GeForce|Radeon|Arc)\s+/i, "").replace(/(^|\s)Graphics$/i, "").trim();
  return model || (/^Graphics$/i.test(family) ? full : family) || n;
}
