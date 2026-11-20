import type { ButtonHTMLAttributes } from "react";
import { cn } from "../../lib/cn";

interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
    variant?: "primary" | "secondary" | "danger" | "ghost-danger";
    fullWidth?: boolean;
}

const variantClasses: Record<NonNullable<ButtonProps["variant"]>, string> = {
    primary: "bg-helios-solar text-helios-main hover:brightness-110",
    secondary: "border border-helios-line/30 text-helios-ink hover:bg-helios-surface-soft",
    danger: "bg-status-error/15 text-status-error hover:bg-status-error/25",
    "ghost-danger": "text-status-error hover:bg-status-error/10",
};

export default function Button({ variant = "primary", fullWidth = false, className, ...props }: ButtonProps) {
    return (
        <button
            {...props}
            className={cn(
                "inline-flex items-center justify-center gap-2 rounded-md px-4 py-2 text-sm font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-60",
                variantClasses[variant],
                fullWidth && "w-full",
                className,
            )}
        />
    );
}
