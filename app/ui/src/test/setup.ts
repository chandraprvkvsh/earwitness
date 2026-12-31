import { cleanup } from "@testing-library/react";
import { afterEach } from "vitest";

afterEach(cleanup);

// jsdom has no dialogs, no scrolling and no media.
HTMLDialogElement.prototype.showModal = function () {
  this.open = true;
};
HTMLDialogElement.prototype.close = function () {
  this.open = false;
};
Element.prototype.scrollIntoView = () => undefined;
window.matchMedia = (query: string) => ({ matches: false, media: query, addEventListener: () => undefined, removeEventListener: () => undefined }) as unknown as MediaQueryList;
Element.prototype.setPointerCapture = () => undefined;
HTMLMediaElement.prototype.load = () => undefined;
HTMLMediaElement.prototype.play = function () {
  Object.defineProperty(this, "paused", { value: false, configurable: true });
  return Promise.resolve();
};
HTMLMediaElement.prototype.pause = function () {
  Object.defineProperty(this, "paused", { value: true, configurable: true });
};
HTMLCanvasElement.prototype.getContext = () => null;
