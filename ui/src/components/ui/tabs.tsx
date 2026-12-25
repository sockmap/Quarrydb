import * as Primitive from "@radix-ui/react-tabs";
import type { ComponentProps } from "react";
import { cn } from "@/lib/cn";

export const Tabs = Primitive.Root;

export function TabsList({ className, ...props }: ComponentProps<typeof Primitive.List>) {
  return <Primitive.List className={cn("flex items-stretch", className)} {...props} />;
}

export function TabsTrigger({ className, ...props }: ComponentProps<typeof Primitive.Trigger>) {
  return (
    <Primitive.Trigger
      className={cn(
        "relative flex h-11 items-center gap-1.5 border-r border-line px-3.5 text-[13px] lg:h-9 font-medium text-muted transition-colors hover:text-ink focus-visible:-outline-offset-2 data-[state=active]:bg-face data-[state=active]:text-ink",
        "after:absolute after:inset-x-0 after:top-0 after:h-[3px] after:origin-left after:scale-x-0 after:bg-rust after:transition-transform after:duration-200 data-[state=active]:after:scale-x-100",
        className,
      )}
      {...props}
    />
  );
}

export function TabsContent({ className, ...props }: ComponentProps<typeof Primitive.Content>) {
  return (
    <Primitive.Content
      className={cn("min-h-0 flex-1 focus-visible:-outline-offset-2 data-[state=inactive]:hidden", className)}
      {...props}
    />
  );
}
