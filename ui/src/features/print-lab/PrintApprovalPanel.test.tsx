import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { describe, expect, it, vi } from "vitest";
import { ElicitCard, type ElicitItem } from "../../Modes";
import { isPrintPreflight, printPreflightSpec } from "./PrintApprovalPanel";

const item: ElicitItem = {
  kind:"elicit",id:"approved-one",server:"3D printer",
  message:"Start printing fixture.gcode on K2?\n\n• Printer: 127.0.0.1\n• Material: PLA, box 1 slot 1\n• Filament: 50 g remains\n• You confirm: The plate is on, clean and empty.\n• It levels and calibrates first.",
  mode:"form",url:"",fieldName:"answer",fieldTitle:"Your answer",secret:false,
  options:[{label:"Start print",description:"",recommended:false},{label:"Not now",description:"",recommended:false}],
  answer:null,
};
describe("receipt-bound print pre-flight", () => {
  it("shows all receipt facts and sends exactly one native approval", async () => {
    const user = userEvent.setup();
    const onAnswer = vi.fn();
    render(<ElicitCard item={item} onAnswer={onAnswer}/>);
    expect(screen.getByRole("group",{name:"Print pre-flight approval"})).toBeVisible();
    for (const part of ["PLA, box 1 slot 1","50 g remains","clean and empty","calibrates first"]) {
      expect(screen.getByText(new RegExp(part))).toBeVisible();
    }
    await user.click(screen.getByRole("button",{name:"Start print"}));
    expect(onAnswer.mock.calls).toEqual([["accept","Start print","answer"]]);
    expect(screen.queryByRole("button",{name:"Start print"})).toBeNull();
    expect(screen.getByText("You chose: Start print")).toBeVisible();
  });
  it("Not now declines without starting and generic panels aren't native permits", async () => {
    const user = userEvent.setup(), onAnswer = vi.fn();
    render(<ElicitCard item={item} onAnswer={onAnswer}/>);
    await user.click(screen.getByRole("button",{name:"Not now"}));
    expect(onAnswer.mock.calls).toEqual([["decline","","answer"]]);
    expect(isPrintPreflight({...item,server:"some connector"})).toBe(false);
    expect(isPrintPreflight({...item,message:"Pause the print?"})).toBe(false);
    expect(printPreflightSpec(item.message,false).elements.some((e)=>e.type==="button")).toBe(false);
  });
});
