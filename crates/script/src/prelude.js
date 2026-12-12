// Postman-compatible `pm` API for the QuickJS sandbox.
//
// Protocol with the Rust host:
//   1. The host evaluates this file once per execution.
//   2. The host calls `__pm_host.init(inputJson)` with the serialized context.
//   3. The host runs the user script, then calls `runNextTimer()` until it returns false,
//      draining the job queue after each step.
//   4. The host calls `__pm_host.output()` which returns the result as a JSON string.
// Host functions are captured by the host before the user script runs, so a script
// overwriting these globals cannot break the protocol.
(function (global) {
  'use strict';

  // Captured built-ins, so user scripts patching globals cannot break the output.
  const stringify = JSON.stringify;
  const parse = JSON.parse;
  const ObjectKeys = Object.keys;
  const ArrayIsArray = Array.isArray;
  const ArrayFrom = Array.from;

  // ---------------------------------------------------------------- state

  let input = null;
  const scopes = { global: new Map(), collection: new Map(), environment: new Map(), data: new Map(), local: new Map() };
  const tests = [];
  const consoleLines = [];
  let nextRequest = 'Default';
  let request = { method: 'GET', url: '', headers: [], body: null };
  let requestBodyWasNull = true;
  let timers = [];
  let timerSeq = 0;
  let virtualNow = 0;

  // ---------------------------------------------------------------- helpers

  function toStoredString(v) {
    if (typeof v === 'string') return v;
    if (v !== null && typeof v === 'object') {
      try {
        const s = stringify(v);
        if (s !== undefined) return s;
      } catch (_e) {
        /* fall through */
      }
    }
    return String(v);
  }

  function lower(s) {
    return String(s).toLowerCase();
  }

  function hasOwn(o, k) {
    return Object.prototype.hasOwnProperty.call(o, k);
  }

  function formatError(e) {
    if (e instanceof Error) {
      const name = e.name || 'Error';
      return e.message ? name + ': ' + e.message : name;
    }
    try {
      return typeof e === 'string' ? e : String(e);
    } catch (_e) {
      return 'Unknown error';
    }
  }

  function testErrorMessage(e) {
    if (e instanceof Error) return e.message || e.name || 'Error';
    try {
      return String(e);
    } catch (_e) {
      return 'Unknown error';
    }
  }

  function uuid() {
    const hex = '0123456789abcdef';
    let s = '';
    for (let i = 0; i < 36; i++) {
      if (i === 8 || i === 13 || i === 18 || i === 23) s += '-';
      else if (i === 14) s += '4';
      else if (i === 19) s += hex[(Math.random() * 4) | 8];
      else s += hex[(Math.random() * 16) | 0];
    }
    return s;
  }

  function dynamicVar(name) {
    switch (name) {
      case '$guid':
      case '$randomUUID':
        return uuid();
      case '$timestamp':
        return String(Math.floor(Date.now() / 1000));
      case '$isoTimestamp':
        return new Date().toISOString();
      case '$randomInt':
        return String(Math.floor(Math.random() * 1001));
      case '$randomBoolean':
        return String(Math.random() < 0.5);
      default:
        return undefined;
    }
  }

  // Replace `{{name}}` using `lookup(name)`; unresolved references stay literal.
  function replaceVars(str, lookup) {
    if (str === undefined || str === null) return str;
    return String(str).replace(/\{\{([^{}]+)\}\}/g, function (whole, name) {
      const v = lookup(name);
      if (v !== undefined) return v;
      const d = name.charAt(0) === '$' ? dynamicVar(name) : undefined;
      return d !== undefined ? d : whole;
    });
  }

  const PRECEDENCE = ['local', 'data', 'environment', 'collection', 'global'];

  function resolveVar(key) {
    for (let i = 0; i < PRECEDENCE.length; i++) {
      const m = scopes[PRECEDENCE[i]];
      if (m.has(key)) return m.get(key);
    }
    return undefined;
  }

  // ---------------------------------------------------------------- variable scopes

  function makeScope(name, readOnly) {
    const map = function () {
      return scopes[name];
    };
    const scope = {
      get: function (k) {
        return map().get(String(k));
      },
      set: function (k, v) {
        if (readOnly) return;
        map().set(String(k), toStoredString(v));
      },
      unset: function (k) {
        if (readOnly) return;
        map().delete(String(k));
      },
      has: function (k) {
        return map().has(String(k));
      },
      clear: function () {
        if (readOnly) return;
        map().clear();
      },
      toObject: function () {
        const o = {};
        map().forEach(function (v, k) {
          o[k] = v;
        });
        return o;
      },
      replaceIn: function (str) {
        return replaceVars(str, function (k) {
          return map().get(k);
        });
      },
    };
    return scope;
  }

  const variables = {
    get: function (k) {
      return resolveVar(String(k));
    },
    set: function (k, v) {
      scopes.local.set(String(k), toStoredString(v));
    },
    unset: function (k) {
      scopes.local.delete(String(k));
    },
    has: function (k) {
      return resolveVar(String(k)) !== undefined;
    },
    clear: function () {
      scopes.local.clear();
    },
    toObject: function () {
      const o = {};
      for (let i = PRECEDENCE.length - 1; i >= 0; i--) {
        scopes[PRECEDENCE[i]].forEach(function (v, k) {
          o[k] = v;
        });
      }
      return o;
    },
    replaceIn: function (str) {
      return replaceVars(str, resolveVar);
    },
  };

  // ---------------------------------------------------------------- inspect (chai-like)

  function inspect(v, depth) {
    if (depth === undefined) depth = 0;
    if (v === null) return 'null';
    if (v === undefined) return 'undefined';
    const t = typeof v;
    if (t === 'string') return "'" + v + "'";
    if (t === 'number') return v === 0 && 1 / v < 0 ? '-0' : String(v);
    if (t === 'bigint') return String(v) + 'n';
    if (t === 'boolean' || t === 'symbol') return String(v);
    if (t === 'function') return '[Function' + (v.name ? ': ' + v.name : '') + ']';
    if (v instanceof RegExp) return String(v);
    if (v instanceof Date) return isNaN(v.getTime()) ? 'Invalid Date' : v.toISOString();
    if (v instanceof Error) return v.name + (v.message ? ': ' + v.message : '');
    if (v instanceof PmResponse) return 'response';
    if (ArrayIsArray(v)) {
      if (v.length === 0) return '[]';
      if (depth >= 2) return '[Array]';
      const items = [];
      for (let i = 0; i < v.length && i < 50; i++) items.push(inspect(v[i], depth + 1));
      if (v.length > 50) items.push('... ' + (v.length - 50) + ' more items');
      return '[ ' + items.join(', ') + ' ]';
    }
    if (v instanceof Map || v instanceof Set) return (v instanceof Map ? 'Map' : 'Set') + '{size: ' + v.size + '}';
    const keys = ObjectKeys(v);
    if (keys.length === 0) return '{}';
    if (depth >= 2) return '[Object]';
    const parts = [];
    for (let i = 0; i < keys.length && i < 50; i++) {
      const k = keys[i];
      const key = /^[A-Za-z_$][\w$]*$/.test(k) ? k : "'" + k + "'";
      parts.push(key + ': ' + inspect(v[k], depth + 1));
    }
    if (keys.length > 50) parts.push('...');
    return '{ ' + parts.join(', ') + ' }';
  }

  function deepEqual(a, b, seen) {
    if (a === b) return a !== 0 || 1 / a === 1 / b;
    if (typeof a === 'number' && typeof b === 'number') return a !== a && b !== b;
    if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
    if (Object.getPrototypeOf(a) !== Object.getPrototypeOf(b)) return false;
    if (a instanceof Date) return a.getTime() === b.getTime();
    if (a instanceof RegExp) return String(a) === String(b);
    seen = seen || [];
    for (let i = 0; i < seen.length; i++) {
      if (seen[i][0] === a && seen[i][1] === b) return true;
    }
    seen.push([a, b]);
    if (ArrayIsArray(a)) {
      if (a.length !== b.length) return false;
      for (let i = 0; i < a.length; i++) if (!deepEqual(a[i], b[i], seen)) return false;
      return true;
    }
    if (a instanceof Map || a instanceof Set) {
      if (a.size !== b.size) return false;
      const ea = ArrayFrom(a.entries());
      const eb = ArrayFrom(b.entries());
      for (let i = 0; i < ea.length; i++) if (!deepEqual(ea[i], eb[i], seen)) return false;
      return true;
    }
    const ka = ObjectKeys(a);
    const kb = ObjectKeys(b);
    if (ka.length !== kb.length) return false;
    for (let i = 0; i < ka.length; i++) {
      if (!hasOwn(b, ka[i])) return false;
      if (!deepEqual(a[ka[i]], b[ka[i]], seen)) return false;
    }
    return true;
  }

  function typeOf(v) {
    if (v === null) return 'null';
    if (ArrayIsArray(v)) return 'array';
    if (v instanceof RegExp) return 'regexp';
    if (v instanceof Date) return 'date';
    if (v instanceof Map) return 'map';
    if (v instanceof Set) return 'set';
    if (v instanceof Error) return 'error';
    if (v instanceof Promise) return 'promise';
    return typeof v;
  }

  // ---------------------------------------------------------------- assertions

  class AssertionError extends Error {
    constructor(message) {
      super(message);
      this.name = 'AssertionError';
    }
  }

  function Assertion(obj, flags) {
    this._obj = obj;
    this._not = false;
    this._deep = false;
    this._own = false;
    this._contains = false;
    this._any = false;
    this._doLength = false;
    if (flags) {
      for (const k in flags) this[k] = flags[k];
    }
  }

  // `positive` is the raw result; messages follow chai: `msg` for the positive form and
  // `negMsg` for the `.not` form.
  Assertion.prototype._assert = function (positive, msg, negMsg) {
    const ok = this._not ? !positive : !!positive;
    if (!ok) {
      const text = this._not ? negMsg : msg;
      throw new AssertionError(this._message ? this._message + ': ' + text : text);
    }
    return this;
  };

  Assertion.prototype._subject = function () {
    return inspect(this._obj);
  };

  function chainGetter(name, fn) {
    Object.defineProperty(Assertion.prototype, name, { get: fn, configurable: true });
  }

  [
    'to',
    'be',
    'been',
    'is',
    'that',
    'which',
    'and',
    'has',
    'have',
    'with',
    'at',
    'of',
    'same',
    'but',
    'does',
    'still',
    'also',
  ].forEach(function (w) {
    chainGetter(w, function () {
      return this;
    });
  });

  chainGetter('not', function () {
    this._not = !this._not;
    return this;
  });
  chainGetter('deep', function () {
    this._deep = true;
    return this;
  });
  chainGetter('own', function () {
    this._own = true;
    return this;
  });
  chainGetter('any', function () {
    this._any = true;
    return this;
  });
  chainGetter('all', function () {
    this._any = false;
    return this;
  });

  // A property that is both callable (`.include(x)`) and chainable (`.include.keys(...)`).
  function chainableMethod(names, method, chainingBehavior) {
    names.forEach(function (name) {
      chainGetter(name, function () {
        const self = this;
        if (chainingBehavior) chainingBehavior.call(self);
        const fn = function () {
          return method.apply(fn, arguments);
        };
        Object.setPrototypeOf(fn, self);
        return fn;
      });
    });
  }

  function propAssertion(names, fn) {
    names.forEach(function (name) {
      chainGetter(name, function () {
        fn.call(this);
        return this;
      });
    });
  }

  function method(names, fn) {
    names.forEach(function (name) {
      Assertion.prototype[name] = fn;
    });
  }

  function isResponse(o) {
    return o instanceof PmResponse;
  }

  function responseStatusCheck(self, ok, label) {
    const code = requireResponse(self, label).code;
    return self._assert(
      ok(code),
      'expected response code to be ' + label + ' but found ' + code,
      'expected response code to not be ' + label + ' but found ' + code,
    );
  }

  propAssertion(['ok'], function () {
    if (isResponse(this._obj)) {
      responseStatusCheck(this, (c) => c >= 200 && c < 300, '2XX');
      return;
    }
    this._assert(this._obj, 'expected ' + this._subject() + ' to be truthy', 'expected ' + this._subject() + ' to be falsy');
  });
  propAssertion(['success'], function () {
    responseStatusCheck(this, (c) => c >= 200 && c < 300, '2XX');
  });
  propAssertion(['error'], function () {
    responseStatusCheck(this, (c) => c >= 400 && c < 600, '4XX or 5XX');
  });
  propAssertion(['clientError'], function () {
    responseStatusCheck(this, (c) => c >= 400 && c < 500, '4XX');
  });
  propAssertion(['serverError'], function () {
    responseStatusCheck(this, (c) => c >= 500 && c < 600, '5XX');
  });
  propAssertion(['notFound'], function () {
    responseStatusCheck(this, (c) => c === 404, '404');
  });
  propAssertion(['unauthorized'], function () {
    responseStatusCheck(this, (c) => c === 401, '401');
  });
  propAssertion(['forbidden'], function () {
    responseStatusCheck(this, (c) => c === 403, '403');
  });
  propAssertion(['badRequest'], function () {
    responseStatusCheck(this, (c) => c === 400, '400');
  });
  propAssertion(['json'], function () {
    const r = requireResponse(this, 'json');
    let parsed = true;
    try {
      parse(r.text());
    } catch (_e) {
      parsed = false;
    }
    this._assert(parsed, 'expected response body to be a valid json', 'expected response body to not be a valid json');
  });
  propAssertion(['true'], function () {
    this._assert(
      this._obj === true,
      'expected ' + this._subject() + ' to be true',
      'expected ' + this._subject() + ' to be false',
    );
  });
  propAssertion(['false'], function () {
    this._assert(
      this._obj === false,
      'expected ' + this._subject() + ' to be false',
      'expected ' + this._subject() + ' to be true',
    );
  });
  propAssertion(['null'], function () {
    this._assert(
      this._obj === null,
      'expected ' + this._subject() + ' to be null',
      'expected ' + this._subject() + ' not to be null',
    );
  });
  propAssertion(['undefined'], function () {
    this._assert(
      this._obj === undefined,
      'expected ' + this._subject() + ' to be undefined',
      'expected ' + this._subject() + ' not to be undefined',
    );
  });
  propAssertion(['NaN'], function () {
    this._assert(
      typeof this._obj === 'number' && this._obj !== this._obj,
      'expected ' + this._subject() + ' to be NaN',
      'expected ' + this._subject() + ' not to be NaN',
    );
  });
  propAssertion(['exist', 'exists'], function () {
    this._assert(
      this._obj !== null && this._obj !== undefined,
      'expected ' + this._subject() + ' to exist',
      'expected ' + this._subject() + ' to not exist',
    );
  });
  propAssertion(['empty'], function () {
    const o = this._obj;
    let empty;
    if (typeof o === 'string' || ArrayIsArray(o)) empty = o.length === 0;
    else if (o instanceof Map || o instanceof Set) empty = o.size === 0;
    else if (o !== null && typeof o === 'object') empty = ObjectKeys(o).length === 0;
    else throw new AssertionError('.empty was passed non-string primitive ' + this._subject());
    this._assert(empty, 'expected ' + this._subject() + ' to be empty', 'expected ' + this._subject() + ' not to be empty');
  });

  method(['equal', 'equals', 'eq'], function (expected) {
    if (this._deep) return this.eql(expected);
    return this._assert(
      this._obj === expected || (this._obj !== this._obj && expected !== expected),
      'expected ' + this._subject() + ' to equal ' + inspect(expected),
      'expected ' + this._subject() + ' to not equal ' + inspect(expected),
    );
  });

  method(['eql', 'eqls'], function (expected) {
    return this._assert(
      deepEqual(this._obj, expected),
      'expected ' + this._subject() + ' to deeply equal ' + inspect(expected),
      'expected ' + this._subject() + ' to not deeply equal ' + inspect(expected),
    );
  });

  chainableMethod(['a', 'an'], function (type) {
    const t = lower(type);
    const article = /^[aeiou]/.test(t) ? 'an ' : 'a ';
    return this._assert(
      typeOf(this._obj) === t,
      'expected ' + this._subject() + ' to be ' + article + t,
      'expected ' + this._subject() + ' not to be ' + article + t,
    );
  });

  function includes(obj, val, deep) {
    if (typeof obj === 'string') return obj.indexOf(String(val)) !== -1;
    if (ArrayIsArray(obj)) {
      for (let i = 0; i < obj.length; i++) {
        if (deep ? deepEqual(obj[i], val) : obj[i] === val) return true;
      }
      return false;
    }
    if (obj instanceof Set) return obj.has(val);
    if (obj instanceof Map) {
      let found = false;
      obj.forEach(function (v) {
        if (deep ? deepEqual(v, val) : v === val) found = true;
      });
      return found;
    }
    if (obj !== null && typeof obj === 'object' && val !== null && typeof val === 'object') {
      const keys = ObjectKeys(val);
      for (let i = 0; i < keys.length; i++) {
        const k = keys[i];
        if (!(k in obj)) return false;
        if (deep ? !deepEqual(obj[k], val[k]) : obj[k] !== val[k]) return false;
      }
      return true;
    }
    throw new AssertionError('the given combination of arguments (' + typeOf(obj) + ' and ' + typeOf(val) + ') is invalid for this assertion');
  }

  chainableMethod(
    ['include', 'includes', 'contain', 'contains'],
    function (val) {
      return this._assert(
        includes(this._obj, val, this._deep),
        'expected ' + this._subject() + ' to ' + (this._deep ? 'deep ' : '') + 'include ' + inspect(val),
        'expected ' + this._subject() + ' to not ' + (this._deep ? 'deep ' : '') + 'include ' + inspect(val),
      );
    },
    function () {
      this._contains = true;
    },
  );

  method(['property'], function (name, value) {
    const obj = this._obj;
    let has;
    if (obj === null || obj === undefined) has = false;
    else if (this._own) has = hasOwn(Object(obj), name);
    else has = name in Object(obj);
    const label = (this._deep ? 'deep ' : '') + (this._own ? 'own ' : '') + 'property ' + inspect(name);
    if (arguments.length > 1) {
      const actual = has ? obj[name] : undefined;
      const matches = has && (this._deep ? deepEqual(actual, value) : actual === value);
      this._assert(
        matches,
        'expected ' + this._subject() + ' to have ' + label + ' of ' + inspect(value) + ', but got ' + inspect(actual),
        'expected ' + this._subject() + ' to not have ' + label + ' of ' + inspect(value),
      );
      return this;
    }
    this._assert(has, 'expected ' + this._subject() + ' to have ' + label, 'expected ' + this._subject() + ' to not have ' + label);
    // Like chai, `.property(name)` changes the subject to the property value.
    if (has && !this._not) {
      return new Assertion(obj[name]);
    }
    return this;
  });

  method(['ownProperty', 'haveOwnProperty'], function (name, value) {
    this._own = true;
    return arguments.length > 1 ? this.property(name, value) : this.property(name);
  });

  function lengthOf(o) {
    if (o instanceof Map || o instanceof Set) return o.size;
    return o === null || o === undefined ? undefined : o.length;
  }

  chainableMethod(
    ['lengthOf', 'length'],
    function (n) {
      const len = lengthOf(this._obj);
      return this._assert(
        len === n,
        'expected ' + this._subject() + ' to have a length of ' + inspect(n) + ' but got ' + inspect(len),
        'expected ' + this._subject() + ' to not have a length of ' + inspect(n),
      );
    },
    function () {
      this._doLength = true;
    },
  );

  function compareMethod(names, cmp, words) {
    method(names, function (n) {
      const actual = this._doLength ? lengthOf(this._obj) : this._obj;
      if (this._doLength) {
        return this._assert(
          cmp(actual, n),
          'expected ' + this._subject() + ' to have a length ' + words + ' ' + inspect(n) + ' but got ' + inspect(actual),
          'expected ' + this._subject() + ' to not have a length ' + words + ' ' + inspect(n),
        );
      }
      return this._assert(
        cmp(actual, n),
        'expected ' + this._subject() + ' to be ' + words + ' ' + inspect(n),
        'expected ' + this._subject() + ' to not be ' + words + ' ' + inspect(n),
      );
    });
  }

  compareMethod(['above', 'gt', 'greaterThan'], (a, b) => a > b, 'above');
  compareMethod(['below', 'lt', 'lessThan'], (a, b) => a < b, 'below');
  compareMethod(['least', 'gte', 'greaterThanOrEqual'], (a, b) => a >= b, 'at least');
  compareMethod(['most', 'lte', 'lessThanOrEqual'], (a, b) => a <= b, 'at most');

  method(['within'], function (start, finish) {
    const actual = this._doLength ? lengthOf(this._obj) : this._obj;
    const range = inspect(start) + '..' + inspect(finish);
    const subj = this._doLength ? this._subject() + ' to have a length within ' : this._subject() + ' to be within ';
    return this._assert(
      actual >= start && actual <= finish,
      'expected ' + subj + range,
      'expected ' + subj.replace(/ to /, ' to not ') + range,
    );
  });

  method(['match', 'matches'], function (re) {
    return this._assert(
      re instanceof RegExp ? re.test(String(this._obj)) : String(this._obj).indexOf(String(re)) !== -1,
      'expected ' + this._subject() + ' to match ' + inspect(re),
      'expected ' + this._subject() + ' not to match ' + inspect(re),
    );
  });

  method(['string'], function (s) {
    return this._assert(
      typeof this._obj === 'string' && this._obj.indexOf(s) !== -1,
      'expected ' + this._subject() + ' to contain ' + inspect(s),
      'expected ' + this._subject() + ' to not contain ' + inspect(s),
    );
  });

  method(['oneOf'], function (list) {
    const obj = this._obj;
    const deep = this._deep;
    const found = (list || []).some(function (x) {
      return deep ? deepEqual(x, obj) : x === obj;
    });
    return this._assert(
      found,
      'expected ' + this._subject() + ' to be one of ' + inspect(list),
      'expected ' + this._subject() + ' to not be one of ' + inspect(list),
    );
  });

  method(['instanceof', 'instanceOf'], function (ctor) {
    const name = (ctor && ctor.name) || 'constructor';
    return this._assert(
      this._obj instanceof ctor,
      'expected ' + this._subject() + ' to be an instance of ' + name,
      'expected ' + this._subject() + ' to not be an instance of ' + name,
    );
  });

  method(['members'], function (list) {
    const obj = this._obj || [];
    const deep = this._deep;
    const has = function (x) {
      return obj.some(function (y) {
        return deep ? deepEqual(x, y) : x === y;
      });
    };
    const ok = this._contains ? list.every(has) : obj.length === list.length && list.every(has);
    return this._assert(
      ok,
      'expected ' + this._subject() + ' to have the same members as ' + inspect(list),
      'expected ' + this._subject() + ' to not have the same members as ' + inspect(list),
    );
  });

  method(['keys', 'key'], function () {
    let expected;
    if (arguments.length === 1 && ArrayIsArray(arguments[0])) expected = arguments[0].slice();
    else if (arguments.length === 1 && arguments[0] !== null && typeof arguments[0] === 'object') expected = ObjectKeys(arguments[0]);
    else expected = ArrayFrom(arguments);
    expected = expected.map(String);
    const obj = this._obj;
    const actual = obj instanceof Map ? ArrayFrom(obj.keys()).map(String) : ObjectKeys(Object(obj));
    let ok;
    if (this._any) {
      ok = expected.some((k) => actual.indexOf(k) !== -1);
    } else {
      ok = expected.every((k) => actual.indexOf(k) !== -1);
      if (!this._contains) ok = ok && actual.length === expected.length;
    }
    const list = expected.map((k) => inspect(k)).join(', ');
    const word = (this._any ? 'any of ' : '') + (expected.length > 1 ? 'keys ' : 'key ');
    return this._assert(
      ok,
      'expected ' + this._subject() + ' to have ' + word + list,
      'expected ' + this._subject() + ' to not have ' + word + list,
    );
  });

  method(['throw', 'throws', 'Throw'], function (expected) {
    let threw = false;
    let err;
    try {
      this._obj();
    } catch (e) {
      threw = true;
      err = e;
    }
    let ok = threw;
    if (threw && expected !== undefined) {
      const msg = err && err.message !== undefined ? String(err.message) : String(err);
      if (expected instanceof RegExp) ok = expected.test(msg);
      else if (typeof expected === 'string') ok = msg.indexOf(expected) !== -1;
      else if (typeof expected === 'function') ok = err instanceof expected;
    }
    return this._assert(
      ok,
      'expected ' + this._subject() + ' to throw' + (expected !== undefined ? ' ' + inspect(expected) : ' an error'),
      'expected ' + this._subject() + ' to not throw' + (expected !== undefined ? ' ' + inspect(expected) : ' an error'),
    );
  });

  method(['satisfy', 'satisfies'], function (fn) {
    return this._assert(
      !!fn(this._obj),
      'expected ' + this._subject() + ' to satisfy ' + inspect(fn),
      'expected ' + this._subject() + ' to not satisfy ' + inspect(fn),
    );
  });

  // ---- response-specific assertions (pm.response.to.*)

  function requireResponse(a, what) {
    if (!isResponse(a._obj)) throw new AssertionError('expected a response object for .' + what);
    return a._obj;
  }

  method(['status'], function (expected) {
    const r = requireResponse(this, 'status');
    if (typeof expected === 'string') {
      return this._assert(
        r.status === expected,
        "expected response to have status reason '" + expected + "' but got '" + r.status + "'",
        "expected response to not have status reason '" + expected + "'",
      );
    }
    return this._assert(
      r.code === expected,
      'expected response to have status code ' + inspect(expected) + ' but got ' + inspect(r.code),
      'expected response to not have status code ' + inspect(expected),
    );
  });

  method(['header'], function (name, value) {
    const r = requireResponse(this, 'header');
    const has = r.headers.has(name);
    if (arguments.length < 2) {
      return this._assert(
        has,
        "expected response to have header with key '" + name + "'",
        "expected response to not have header with key '" + name + "'",
      );
    }
    const actual = r.headers.get(name);
    return this._assert(
      has && actual === String(value),
      "expected response to have header '" + name + "' with value '" + value + "' but got '" + actual + "'",
      "expected response to not have header '" + name + "' with value '" + value + "'",
    );
  });

  function getPath(obj, path) {
    const parts = String(path)
      .replace(/\[(\w+)\]/g, '.$1')
      .replace(/^\./, '')
      .split('.')
      .filter((p) => p.length > 0);
    let cur = obj;
    for (let i = 0; i < parts.length; i++) {
      if (cur === null || typeof cur !== 'object' || !(parts[i] in cur)) return { found: false };
      cur = cur[parts[i]];
    }
    return { found: true, value: cur };
  }

  method(['jsonBody'], function (path, value) {
    const r = requireResponse(this, 'jsonBody');
    let body;
    let valid = true;
    try {
      body = parse(r.text());
    } catch (_e) {
      valid = false;
    }
    if (arguments.length === 0) {
      return this._assert(valid, 'expected response body to be a valid json', 'expected response body to not be a valid json');
    }
    if (!valid) throw new AssertionError('expected response body to be a valid json');
    if (path !== null && typeof path === 'object') {
      return this._assert(
        deepEqual(body, path),
        'expected response body json to equal ' + inspect(path) + ' but got ' + inspect(body),
        'expected response body json to not equal ' + inspect(path),
      );
    }
    const res = getPath(body, path);
    if (arguments.length < 2) {
      return this._assert(
        res.found,
        "expected response body json to have path '" + path + "'",
        "expected response body json to not have path '" + path + "'",
      );
    }
    return this._assert(
      res.found && deepEqual(res.value, value),
      "expected response body json at '" + path + "' to contain " + inspect(value) + ' but got ' + inspect(res.value),
      "expected response body json at '" + path + "' to not contain " + inspect(value),
    );
  });

  method(['body'], function (expected) {
    const r = requireResponse(this, 'body');
    const text = r.text();
    if (arguments.length === 0) {
      return this._assert(text.length > 0, 'expected response to have content in body', 'expected response to not have content in body');
    }
    if (expected instanceof RegExp) {
      return this._assert(
        expected.test(text),
        'expected response body text to match ' + inspect(expected),
        'expected response body text to not match ' + inspect(expected),
      );
    }
    if (expected !== null && typeof expected === 'object') {
      let body;
      try {
        body = parse(text);
      } catch (_e) {
        body = undefined;
      }
      return this._assert(
        deepEqual(body, expected),
        'expected response body json to equal ' + inspect(expected) + ' but got ' + inspect(body),
        'expected response body json to not equal ' + inspect(expected),
      );
    }
    return this._assert(
      text === String(expected),
      'expected response body to equal ' + inspect(String(expected)) + ' but got ' + inspect(text),
      'expected response body to not equal ' + inspect(String(expected)),
    );
  });

  propAssertion(['withBody'], function () {
    const r = requireResponse(this, 'withBody');
    this._assert(r.text().length > 0, 'expected response to have content in body', 'expected response to not have content in body');
  });

  function expect(value, message) {
    return new Assertion(value, message === undefined ? undefined : { _message: String(message) });
  }
  expect.fail = function (message) {
    throw new AssertionError(message || 'expect.fail()');
  };

  // ---------------------------------------------------------------- headers

  function headerKey(h) {
    return lower(h.key);
  }

  function parseHeaderArg(h, v) {
    if (typeof h === 'string' && v !== undefined) return { key: h, value: String(v) };
    if (typeof h === 'string') {
      const i = h.indexOf(':');
      return i === -1 ? { key: h.trim(), value: '' } : { key: h.slice(0, i).trim(), value: h.slice(i + 1).trim() };
    }
    if (h && typeof h === 'object') {
      return { key: String(h.key !== undefined ? h.key : h.name), value: h.value === undefined ? '' : String(h.value) };
    }
    return null;
  }

  // `getList` returns the live array of `{key, value}` pairs; mutations go through it.
  function makeHeaderList(getList, mutable) {
    const api = {
      get: function (name) {
        const n = lower(name);
        const list = getList();
        for (let i = 0; i < list.length; i++) if (headerKey(list[i]) === n) return list[i].value;
        return undefined;
      },
      has: function (name, value) {
        const n = lower(name);
        return getList().some(function (h) {
          return headerKey(h) === n && (value === undefined || h.value === String(value));
        });
      },
      one: function (name) {
        const n = lower(name);
        const h = getList().find((x) => headerKey(x) === n);
        return h ? { key: h.key, value: h.value } : undefined;
      },
      toObject: function () {
        const o = {};
        getList().forEach(function (h) {
          o[h.key] = h.value;
        });
        return o;
      },
      all: function () {
        return getList().map((h) => ({ key: h.key, value: h.value }));
      },
      each: function (fn) {
        getList().forEach(function (h) {
          fn({ key: h.key, value: h.value });
        });
      },
      map: function (fn) {
        return getList().map((h) => fn({ key: h.key, value: h.value }));
      },
      filter: function (fn) {
        return getList()
          .map((h) => ({ key: h.key, value: h.value }))
          .filter(fn);
      },
      count: function () {
        return getList().length;
      },
      toString: function () {
        return getList()
          .map((h) => h.key + ': ' + h.value)
          .join('\n');
      },
    };
    if (mutable) {
      api.add = function (h, v) {
        const parsed = parseHeaderArg(h, v);
        if (parsed && parsed.key) getList().push(parsed);
      };
      api.upsert = function (h, v) {
        const parsed = parseHeaderArg(h, v);
        if (!parsed || !parsed.key) return;
        const list = getList();
        const n = lower(parsed.key);
        for (let i = 0; i < list.length; i++) {
          if (headerKey(list[i]) === n) {
            list[i].value = parsed.value;
            return;
          }
        }
        list.push(parsed);
      };
      api.remove = function (name) {
        const list = getList();
        const pred =
          typeof name === 'function'
            ? (h) => name({ key: h.key, value: h.value })
            : (h) => headerKey(h) === lower(name && typeof name === 'object' ? name.key : name);
        for (let i = list.length - 1; i >= 0; i--) if (pred(list[i])) list.splice(i, 1);
      };
      api.clear = function () {
        getList().length = 0;
      };
    }
    return api;
  }

  function pairsToHeaders(pairs) {
    return (pairs || []).map(function (p) {
      return { key: String(p[0]), value: String(p[1]) };
    });
  }

  // ---------------------------------------------------------------- pm.request

  function makeUrl(str) {
    const s = String(str);
    const m = /^(?:([A-Za-z][A-Za-z0-9+.-]*):\/\/)?([^/?#]*)([^?#]*)(?:\?([^#]*))?(?:#(.*))?$/.exec(s) || [];
    const query = m[4] || '';
    return {
      protocol: m[1] || '',
      host: m[2] || '',
      path: m[3] || '',
      hash: m[5] || '',
      toString: function () {
        return s;
      },
      toJSON: function () {
        return s;
      },
      getHost: function () {
        return (m[2] || '').replace(/^.*@/, '').replace(/:\d+$/, '');
      },
      getPath: function () {
        return m[3] || '/';
      },
      getQueryString: function () {
        return query;
      },
      getRaw: function () {
        return s;
      },
      query: {
        toObject: function () {
          const o = {};
          if (!query) return o;
          query.split('&').forEach(function (part) {
            if (!part) return;
            const i = part.indexOf('=');
            const k = i === -1 ? part : part.slice(0, i);
            const v = i === -1 ? '' : part.slice(i + 1);
            try {
              o[decodeURIComponent(k)] = decodeURIComponent(v);
            } catch (_e) {
              o[k] = v;
            }
          });
          return o;
        },
        get: function (k) {
          return this.toObject()[k];
        },
        has: function (k) {
          return hasOwn(this.toObject(), k);
        },
      },
    };
  }

  const requestBody = {
    mode: 'raw',
    raw: '',
    update: function (v) {
      this.raw = v && typeof v === 'object' ? (v.raw !== undefined ? String(v.raw) : toStoredString(v)) : String(v);
    },
    toString: function () {
      return this.raw === undefined || this.raw === null ? '' : String(this.raw);
    },
    isEmpty: function () {
      return !this.raw;
    },
  };

  const requestHeaders = makeHeaderList(function () {
    return request.headers;
  }, true);

  const pmRequest = {
    headers: requestHeaders,
    toJSON: function () {
      return { method: request.method, url: request.url, headers: requestHeaders.all(), body: requestBody.toString() };
    },
  };
  Object.defineProperty(pmRequest, 'url', {
    enumerable: true,
    get: function () {
      return makeUrl(request.url);
    },
    set: function (v) {
      request.url = v === null || v === undefined ? '' : String(v);
    },
  });
  Object.defineProperty(pmRequest, 'method', {
    enumerable: true,
    get: function () {
      return request.method;
    },
    set: function (v) {
      request.method = String(v).toUpperCase();
    },
  });
  Object.defineProperty(pmRequest, 'body', {
    enumerable: true,
    get: function () {
      return requestBody;
    },
    set: function (v) {
      if (v === null || v === undefined) requestBody.raw = '';
      else requestBody.update(v);
    },
  });

  // ---------------------------------------------------------------- pm.response

  function PmResponse(r) {
    this.code = r.code;
    this.status = r.status;
    this.responseTime = r.response_time_ms;
    this.responseSize = r.size;
    const headerList = pairsToHeaders(r.headers);
    this.headers = makeHeaderList(function () {
      return headerList;
    }, false);
    const body = r.body;
    this.text = function () {
      return body;
    };
    this.json = function () {
      return parse(body);
    };
    this.reason = function () {
      return r.status;
    };
    this.size = function () {
      return { body: body.length, header: 0, total: r.size };
    };
  }
  Object.defineProperty(PmResponse.prototype, 'to', {
    get: function () {
      return new Assertion(this);
    },
  });

  // ---------------------------------------------------------------- pm.test

  function test(name, fn) {
    const entry = { name: String(name), passed: true, error: null };
    tests.push(entry);
    if (typeof fn !== 'function') return pm;
    try {
      const r = fn();
      if (r && typeof r.then === 'function') {
        r.then(undefined, function (e) {
          entry.passed = false;
          entry.error = testErrorMessage(e);
        });
      }
    } catch (e) {
      entry.passed = false;
      entry.error = testErrorMessage(e);
    }
    return pm;
  }
  // Skipped tests are not recorded.
  test.skip = function (_name, _fn) {
    return pm;
  };

  // ---------------------------------------------------------------- console

  function formatArg(a) {
    if (typeof a === 'string') return a;
    if (a === undefined) return 'undefined';
    if (typeof a === 'function') return '[Function' + (a.name ? ': ' + a.name : '') + ']';
    if (a instanceof Error) return formatError(a);
    if (a instanceof Map) return stringify(ArrayFrom(a.entries()));
    if (a instanceof Set) return stringify(ArrayFrom(a.values()));
    if (a !== null && typeof a === 'object') {
      try {
        const s = stringify(a);
        if (s !== undefined) return s;
      } catch (_e) {
        /* circular or otherwise not serializable */
      }
      return inspect(a);
    }
    return String(a);
  }

  function logger(level) {
    return function () {
      const parts = [];
      for (let i = 0; i < arguments.length; i++) parts.push(formatArg(arguments[i]));
      consoleLines.push({ level: level, text: parts.join(' ') });
    };
  }

  const pmConsole = {
    log: logger('Log'),
    info: logger('Info'),
    warn: logger('Warn'),
    error: logger('Error'),
    debug: logger('Log'),
    trace: logger('Log'),
    clear: function () {},
  };

  // ---------------------------------------------------------------- next request

  function setNextRequest(name) {
    nextRequest = name === null || name === undefined ? 'Stop' : { Named: String(name) };
  }

  // ---------------------------------------------------------------- pm object

  const pm = {
    environment: makeScope('environment', false),
    collectionVariables: makeScope('collection', false),
    globals: makeScope('global', false),
    iterationData: makeScope('data', true),
    variables: variables,
    test: test,
    expect: expect,
    request: pmRequest,
    response: undefined,
    info: {},
    execution: { setNextRequest: setNextRequest },
    sendRequest: function () {
      throw new Error('pm.sendRequest is not supported');
    },
  };

  // ---------------------------------------------------------------- timers

  function setTimeout(fn, delay) {
    const id = ++timerSeq;
    if (typeof fn !== 'function') return id;
    const args = ArrayFrom(arguments).slice(2);
    timers.push({ id: id, due: virtualNow + (Number(delay) > 0 ? Number(delay) : 0), fn: fn, args: args });
    return id;
  }

  function clearTimeout(id) {
    timers = timers.filter((t) => t.id !== id);
  }

  // Runs the next queued timer in virtual-time order. Returns false when none is left.
  // The host drains the microtask queue between calls.
  function runNextTimer() {
    if (timers.length === 0) return false;
    timers.sort((a, b) => a.due - b.due || a.id - b.id);
    const t = timers.shift();
    virtualNow = t.due;
    t.fn.apply(undefined, t.args);
    return true;
  }

  // ---------------------------------------------------------------- base64 fallback

  const B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  function btoaFallback(s) {
    s = String(s);
    let out = '';
    for (let i = 0; i < s.length; i += 3) {
      const a = s.charCodeAt(i);
      const b = s.charCodeAt(i + 1);
      const c = s.charCodeAt(i + 2);
      if (a > 255 || b > 255 || c > 255) throw new Error('btoa: invalid character');
      const n = (a << 16) | ((b || 0) << 8) | (c || 0);
      out += B64[(n >> 18) & 63] + B64[(n >> 12) & 63];
      out += i + 1 < s.length ? B64[(n >> 6) & 63] : '=';
      out += i + 2 < s.length ? B64[n & 63] : '=';
    }
    return out;
  }
  function atobFallback(s) {
    s = String(s).replace(/[\s=]/g, '');
    let out = '';
    let bits = 0;
    let acc = 0;
    for (let i = 0; i < s.length; i++) {
      const v = B64.indexOf(s[i]);
      if (v === -1) throw new Error('atob: invalid character');
      acc = (acc << 6) | v;
      bits += 6;
      if (bits >= 8) {
        bits -= 8;
        out += String.fromCharCode((acc >> bits) & 255);
      }
    }
    return out;
  }

  // ---------------------------------------------------------------- host protocol

  function fillMap(map, pairs) {
    map.clear();
    (pairs || []).forEach(function (p) {
      map.set(String(p[0]), String(p[1]));
    });
  }

  function init(json) {
    input = parse(json);
    fillMap(scopes.global, input.scopes.global);
    fillMap(scopes.collection, input.scopes.collection);
    fillMap(scopes.environment, input.scopes.environment);
    fillMap(scopes.data, input.scopes.data);
    fillMap(scopes.local, input.scopes.local);

    const req = input.request;
    request = { method: req.method, url: req.url, headers: pairsToHeaders(req.headers), body: req.body };
    requestBodyWasNull = req.body === null || req.body === undefined;
    requestBody.raw = requestBodyWasNull ? '' : req.body;

    const isTest = input.event === 'Test';
    pm.info = {
      eventName: isTest ? 'test' : 'prerequest',
      requestName: input.request_name,
      requestId: '',
      iteration: input.iteration,
      iterationCount: input.iteration_count,
      collectionName: input.collection_name,
    };
    pm.environment.name = input.environment_name;

    if (input.response) pm.response = new PmResponse(input.response);

    const postman = {
      setNextRequest: setNextRequest,
      setEnvironmentVariable: pm.environment.set,
      getEnvironmentVariable: pm.environment.get,
      clearEnvironmentVariable: pm.environment.unset,
      clearEnvironmentVariables: pm.environment.clear,
      setGlobalVariable: pm.globals.set,
      getGlobalVariable: pm.globals.get,
      clearGlobalVariable: pm.globals.unset,
      clearGlobalVariables: pm.globals.clear,
      getResponseHeader: function (name) {
        return pm.response ? pm.response.headers.get(name) : undefined;
      },
    };

    global.pm = pm;
    global.postman = postman;
    global.console = pmConsole;
    global.tests = {};
    global.setTimeout = setTimeout;
    global.clearTimeout = clearTimeout;
    global.environment = pm.environment.toObject();
    global.globals = pm.globals.toObject();
    global.data = pm.iterationData.toObject();
    global.iteration = input.iteration;
    global.request = {
      url: req.url,
      method: req.method,
      headers: requestHeaders.toObject(),
      data: req.body === null ? '' : req.body,
      name: input.request_name,
    };
    if (typeof global.atob !== 'function') global.atob = atobFallback;
    if (typeof global.btoa !== 'function') global.btoa = btoaFallback;
    global.require = function (name) {
      throw new Error("Module '" + name + "' is not available in this sandbox");
    };

    if (pm.response) {
      const r = pm.response;
      global.responseBody = r.text();
      global.responseCode = { code: r.code, name: r.status, detail: r.status };
      global.responseHeaders = r.headers.toObject();
      global.responseTime = r.responseTime;
    }
  }

  function mapToPairs(map) {
    const out = [];
    map.forEach(function (v, k) {
      out.push([k, v]);
    });
    return out;
  }

  function output() {
    const legacy = global.tests;
    const results = tests.map((t) => ({ name: t.name, passed: t.passed, error: t.error }));
    if (legacy !== null && typeof legacy === 'object') {
      ObjectKeys(legacy).forEach(function (k) {
        results.push({ name: k, passed: !!legacy[k], error: null });
      });
    }
    let body = requestBody.raw;
    body = body === null || body === undefined ? '' : String(body);
    if (requestBodyWasNull && body === '') body = null;
    return stringify({
      global: mapToPairs(scopes.global),
      collection: mapToPairs(scopes.collection),
      environment: mapToPairs(scopes.environment),
      local: mapToPairs(scopes.local),
      tests: results,
      console: consoleLines,
      request: {
        method: String(request.method),
        url: String(request.url),
        headers: request.headers.map((h) => [String(h.key), String(h.value)]),
        body: body,
      },
      next_request: nextRequest,
    });
  }

  const host = { init: init, output: output, runNextTimer: runNextTimer, formatError: formatError };
  Object.defineProperty(global, '__pm_host', { value: host, writable: false, configurable: false, enumerable: false });
})(globalThis);
