import { describe, expect, it } from "vitest";
import { XmlParser, type XmlElement } from "./xmlDocument";

const XML = `<?xml version="1.0"?>
<!DOCTYPE model [<!ENTITY x "y">]>
<!-- <vertex x="9"/> -->
<model unit='inch' xmlns:p="urn:p" note="a > b &amp; &#65;&#x42;">
  <metadata name="Title">Fish &lt;3<![CDATA[ <raw> & ]]></metadata>
  <resources><object id="1"><mesh>
    <vertices><vertex x="1" y = "2"/><vertex x="3"></vertex></vertices>
    <triangles><triangle v1="0" p:paint="4"/></triangles>
  </mesh></object><p:object id="2"/></resources>
  <build><item objectid="1"/></build>
</model>`;

type Read = Pick<Element, "nodeName" | "localName" | "getAttribute" | "textContent"> & {
  attributes: ArrayLike<{ name: string; value: string }>;
  children: ArrayLike<Read>;
};
/** All that can be read of an element and those in it. */
function dump(element: Read): unknown {
  return {
    name: element.nodeName,
    local: element.localName,
    attributes: Array.from(element.attributes, ({ name, value }) => [name, value]),
    text: element.textContent,
    children: Array.from(element.children, dump),
  };
}

describe("XML for a worker", () => {
  const ours = new XmlParser().parseFromString(XML);
  const browser = new DOMParser().parseFromString(XML, "application/xml");

  it("reads a document as the browser does", () => {
    expect(browser.querySelector("parsererror")).toBeNull();
    expect(dump(ours.documentElement as unknown as Read)).toEqual(dump(browser.documentElement as unknown as Read));
    expect(ours.documentElement.getAttribute("note")).toBe("a > b & AB");
    expect(ours.documentElement.getAttribute("missing")).toBeNull();
  });

  it.each(["vertex", "object", "vertices vertex", "resources object", "nothing"])("finds the same elements for %s", (selector) => {
    const ids = (found: ArrayLike<XmlElement | Element>) => Array.from(found, (e) => [e.nodeName, e.getAttribute("x"), e.getAttribute("id")]);
    expect(ids(ours.querySelectorAll(selector))).toEqual(ids(browser.querySelectorAll(selector)));
  });

  it.each(["", "text", "<a>", "<a></b>", "<a/><b/>", '<a x="1></a>', "<a", "<!-- a"])("refuses broken XML: %j", (text) => {
    expect(() => new XmlParser().parseFromString(text)).toThrow("broken XML");
  });
});
