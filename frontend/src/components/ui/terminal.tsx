import React, { useLayoutEffect, useRef } from "react";
import { cn } from "../../lib/utils";
import { Loader2 } from "lucide-react";

interface TerminalProps extends React.HTMLAttributes<HTMLDivElement> {
  lines: string[];
  /** Line number of the first line, which drops when earlier lines are added. */
  firstLine: number;
  isLoading?: boolean;
  hasMore?: boolean;
  onScrollTop?: () => void;
}

const isAtBottom = (element: HTMLElement) =>
  element.scrollHeight - element.scrollTop - element.clientHeight < 10;

export const Terminal = React.forwardRef<HTMLDivElement, TerminalProps>(
  ({ className, lines, firstLine, isLoading = false, hasMore = false, onScrollTop, ...props }, ref) => {
    const containerRef = useRef<HTMLDivElement>(null);
    const isAtBottomRef = useRef(true);
    const prevRef = useRef({ firstLine: 0, scrollHeight: 0 });

    // Follow new lines only when at the bottom, and keep the same lines in view
    // when earlier ones are added above
    useLayoutEffect(() => {
      const container = containerRef.current;
      if (!container) return;

      if (isAtBottomRef.current) {
        container.scrollTop = container.scrollHeight;
      } else if (firstLine < prevRef.current.firstLine) {
        container.scrollTop += container.scrollHeight - prevRef.current.scrollHeight;
      }

      prevRef.current = { firstLine, scrollHeight: container.scrollHeight };
      // A restarted job has a short new log, which cannot send a scroll event
      isAtBottomRef.current = isAtBottom(container);
    }, [lines, firstLine]);

    const handleScroll = (e: React.UIEvent<HTMLDivElement>) => {
      const container = e.currentTarget;
      isAtBottomRef.current = isAtBottom(container);

      // Check if scrolled to top (within 50px threshold)
      if (container.scrollTop < 50 && hasMore && !isLoading && onScrollTop) {
        onScrollTop();
      }
    };

    return (
      <div
        ref={(node) => {
          containerRef.current = node;
          if (typeof ref === 'function') {
            ref(node);
          } else if (ref) {
            ref.current = node;
          }
        }}
        className={cn(
          "bg-black text-green-400 font-mono p-4 rounded-lg overflow-auto [overflow-anchor:none] max-h-[600px] text-sm",
          className
        )}
        onScroll={handleScroll}
        {...props}
      >
        {isLoading && hasMore && (
          <div className="flex items-center gap-2 text-yellow-400 mb-2">
            <Loader2 className="h-4 w-4 animate-spin" />
            <span>Loading earlier logs...</span>
          </div>
        )}
        {lines.map((line, i) => (
          <div key={firstLine + i} className="whitespace-pre-wrap break-all">
            {line}
          </div>
        ))}
      </div>
    );
  }
);
Terminal.displayName = "Terminal";