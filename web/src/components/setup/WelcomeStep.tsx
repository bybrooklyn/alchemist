interface WelcomeStepProps {
    onGetStarted: () => void;
}

export default function WelcomeStep(
    { onGetStarted }: WelcomeStepProps
) {
    return (
        <div
            key="welcome"
            className="flex min-h-[60vh] flex-col items-center justify-center gap-6 px-6 text-center"
        >
            <div className="space-y-2">
                <h1 className="text-2xl font-semibold text-helios-ink">
                    Set up Alchemist
                </h1>
                <p className="max-w-sm text-sm text-helios-slate">
                    Choose your library folders, how files are encoded, and an admin account.
                </p>
            </div>

            <button
                type="button"
                onClick={onGetStarted}
                className="rounded-md bg-helios-solar px-5 py-2.5 text-sm font-medium text-helios-main hover:brightness-110"
            >
                Get started
            </button>
        </div>
    );
}
