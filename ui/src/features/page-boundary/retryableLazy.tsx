import {
  createContext,
  lazy,
  useContext,
  type ComponentProps,
  type ComponentType,
  type LazyExoticComponent,
} from "react";

/** How many times the nearest PageBoundary has been retried. */
export const RetryAttempt = createContext(0);

/** React.lazy keeps a rejected import for good, so a view whose chunk failed
 * once never loads again without a full reload. This loads afresh when the
 * enclosing PageBoundary is retried after a failure. */
export function retryableLazy<T extends ComponentType<any>>(
  load: () => Promise<{ default: T }>,
): ComponentType<ComponentProps<T>> {
  let view: LazyExoticComponent<T> | null = null;
  let failedAt: number | null = null;

  function Retryable(props: ComponentProps<T>) {
    const attempt = useContext(RetryAttempt);
    if (view === null || (failedAt !== null && failedAt < attempt)) {
      failedAt = null;
      view = lazy(() =>
        load().catch((err: unknown) => {
          failedAt = attempt;
          throw err;
        }),
      );
    }
    const View = view;
    return <View {...props} />;
  }
  return Retryable;
}
