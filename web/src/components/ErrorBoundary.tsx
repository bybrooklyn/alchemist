import React, { Component, type ReactNode } from "react";
import { AlertCircle } from "lucide-react";
import { MotionConfig } from "framer-motion";

interface Props {
  children: ReactNode;
  fallback?: ReactNode;
  moduleName?: string;
}

interface State {
    errorMessage: string;
    hasError: boolean;
}

export class ErrorBoundary extends Component<Props, State> {
  public state: State = {
      errorMessage: "",
      hasError: false,
  };

  public static getDerivedStateFromError(error: Error): State {
    return { hasError: true, errorMessage: error.message };
  }

  public componentDidCatch(error: Error, errorInfo: React.ErrorInfo) {
    console.error("Uncaught error in ErrorBoundary:", error, errorInfo);
  }

  public render() {
    if (this.state.hasError) {
      if (this.props.fallback) {
        return this.props.fallback;
      }
      return (
        <div className="flex w-full min-h-[300px] flex-col items-center justify-center p-8 text-center">
          <AlertCircle aria-hidden className="mb-3 h-6 w-6 text-status-error" />
          <h2 className="mb-1 text-lg font-semibold text-helios-ink">Something went wrong</h2>
          <p className="mb-4 max-w-md text-sm text-helios-slate">
            {this.props.moduleName || "This section"} hit an error and could not be shown.
          </p>
          <div className="mb-6 max-h-32 w-full max-w-lg overflow-auto break-words rounded-md bg-helios-main p-4 text-left font-mono text-xs text-status-error">
            {this.state.errorMessage}
          </div>
          <button
            onClick={() => window.location.reload()}
            className="rounded-md bg-helios-solar px-4 py-2 text-sm font-medium text-helios-main hover:brightness-110"
          >
            Reload page
          </button>
        </div>
      );
    }

    return this.props.children;
  }
}

export const withErrorBoundary = <P extends object>(
  WrappedComponent: React.ComponentType<P>,
  moduleName?: string
) => {
  return function WithErrorBoundary(props: P) {
    return (
      <ErrorBoundary moduleName={moduleName}>
        {/* Honors the OS prefers-reduced-motion setting for every
            framer-motion animation in this island's tree. */}
        <MotionConfig reducedMotion="user">
          <WrappedComponent {...props} />
        </MotionConfig>
      </ErrorBoundary>
    );
  };
};
