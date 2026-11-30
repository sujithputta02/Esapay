declare module 'bun:test' {
  export const describe: (name: string, fn: () => void) => void;
  export const it: (name: string, fn: () => void | Promise<void>) => void;
  export const expect: (value: unknown) => any;
  export const mock: <T extends (...args: any[]) => any>(fn: T) => T;
}

declare const Bun: {
  file: (path: string | URL) => {
    text: () => Promise<string>;
  };
};
