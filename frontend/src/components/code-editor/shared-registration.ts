interface Disposable {
  dispose: () => void;
}

/**
 * Monaco language providers are global: registered twice, they suggest
 * everything twice. All open editors share one registration, which ends with
 * the last of them. `acquire` returns the release function.
 */
export function sharedRegistration(register: () => Disposable[]) {
  let users = 0;
  let disposables: Disposable[] = [];
  return () => {
    if (users++ === 0) disposables = register();
    return () => {
      if (--users > 0) return;
      for (const disposable of disposables) disposable.dispose();
      disposables = [];
    };
  };
}
