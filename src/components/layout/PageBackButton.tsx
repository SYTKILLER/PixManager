import { ArrowLeft } from "lucide-react";

import { Button } from "../ui";

export function PageBackButton({ onBack }: { onBack: () => void }) {
  return <Button onClick={onBack} icon={<ArrowLeft size={14} />}>返回</Button>;
}
