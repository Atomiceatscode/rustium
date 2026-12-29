// ---- IndexedDB -----------------------------------------------------------

const namesOf = new WeakMap();
class DOMStringList {
  constructor(key = 0, names) { secret(key); namesOf.set(this, names); }
  get length() { return namesOf.get(this).length; }
  item(i) { need(arguments, 1, 'item', 'DOMStringList'); return namesOf.get(this)[i >>> 0] ?? null; }
  contains(name) { need(arguments, 1, 'contains', 'DOMStringList'); return namesOf.get(this).includes(`${name}`); }
}
const wrapNames = indexed(DOMStringList, (l) => namesOf.get(l));
const newNames = (names) => wrapNames(new DOMStringList(SECRET, [...names].sort((a, b) => a < b ? -1 : a > b ? 1 : 0)));
expose('DOMStringList', DOMStringList);
hide(DOMStringList.prototype, Symbol.iterator, Array.prototype.values);
extend(global, { get indexedDB() { return lazily(23).factory; } });
