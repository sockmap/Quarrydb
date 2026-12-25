import { type VariantProps, cva } from "class-variance-authority";
import type { ComponentProps } from "react";
import { cn } from "@/lib/cn";

const buttonStyles = cva(
  "inline-flex shrink-0 items-center justify-center gap-1.5 rounded-[3px] font-medium whitespace-nowrap transition-[background-color,border-color,transform] duration-150 active:translate-y-px disabled:pointer-events-none disabled:opacity-50",
  {
    variants: {
      variant: {
        signal: "bg-signal text-basalt hover:bg-[#ffd42e]",
        outline: "border border-line bg-face text-ink hover:border-muted hover:bg-cut",
        quiet: "text-muted hover:bg-cut hover:text-ink",
        header: "text-[#c3cdcd] hover:bg-white/10 hover:text-white",
      },
      size: {
        normal: "h-9 px-3 text-sm",
        small: "h-8 px-2.5 text-[13px]",
        icon: "size-9",
      },
    },
    defaultVariants: { variant: "outline", size: "normal" },
  },
);

type ButtonProps = ComponentProps<"button"> & VariantProps<typeof buttonStyles>;

export function Button({ className, variant, size, type = "button", ...props }: ButtonProps) {
  return <button type={type} className={cn(buttonStyles({ variant, size }), className)} {...props} />;
}
