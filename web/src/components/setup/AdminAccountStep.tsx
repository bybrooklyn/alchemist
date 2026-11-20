import { motion } from "framer-motion";
import { UserCircle } from "lucide-react";
import { LabeledInput, StepHeader } from "./SetupControls";

interface AdminAccountStepProps {
    username: string;
    password: string;
    usernameError?: string;
    passwordError?: string;
    onUsernameChange: (value: string) => void;
    onPasswordChange: (value: string) => void;
    onEnter: () => void;
}

export default function AdminAccountStep({
    username,
    password,
    usernameError,
    passwordError,
    onUsernameChange,
    onPasswordChange,
    onEnter,
}: AdminAccountStepProps) {
    const handleEnter = (event: { key: string }) => {
        if (event.key === "Enter") {
            onEnter();
        }
    };

    return (
        <motion.div
            key="account"
            initial={{ opacity: 0, x: 20 }}
            animate={{ opacity: 1, x: 0 }}
            exit={{ opacity: 0, x: -20 }}
            className="space-y-8"
        >
            <StepHeader
                icon={<UserCircle size={20} className="text-helios-solar" />}
                title="Create Your Admin Account"
                subtitle="You'll sign in to Alchemist with this account."
            />

            <div className="max-w-lg space-y-4">
                <LabeledInput
                    label="Admin Username"
                    value={username}
                    onChange={onUsernameChange}
                    onKeyDown={handleEnter}
                    placeholder="admin"
                    helperText="At least 3 characters."
                    error={usernameError}
                />

                <LabeledInput
                    label="Admin Password"
                    type="password"
                    value={password}
                    onChange={onPasswordChange}
                    onKeyDown={handleEnter}
                    placeholder="Choose a strong password"
                    helperText="At least 8 characters."
                    error={passwordError}
                />

            </div>
        </motion.div>
    );
}
