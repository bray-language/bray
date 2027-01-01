# Bray runtime exception

Version 1.0

Bray is licensed under the [GNU Affero General Public License, version 3](LICENSE), called the License below. This
exception is an additional permission under section 7 of the License. It lets you distribute the programs that you build
with Bray under terms of your choice, although they contain parts of Bray. The Runtime Library itself stays under the
License.

## 1. Definitions

The **Runtime Library** is the material of Bray that becomes part of the programs that Bray builds:

- the `core` and `std` libraries, including their files for each target,
- the runtime, including the numeric runtime, the observation support and the test host,
- the crates `bray-platform-abi`, `bray-platform-abi-support`, `bray-platform-abi-temporal` and `bray-runtime-abi`,
- declarations and code of Bray that its compiler itself copies or generates into its output.

It includes modified versions of this material. It does not include third-party material, which has its own licenses.

**Your Code** is any work that is not derived from the Runtime Library. Code does not count as derived from it only
because it uses the declarations of the Runtime Library, implements its traits, or is compiled, inlined or linked
together with it.

A **Built Work** is what a compiler or linker produces from Your Code together with the Runtime Library. Examples are an
executable, a library, a test program, an object file and a compiled package.

## 2. Permission

You may run, copy, convey and otherwise propagate a Built Work under terms of your choice, and let users interact with
it through a network. The License does not require you to provide the source of Your Code or to license Your Code or the
Built Work under the License. When the Runtime Library in it is unmodified, the License does not require you to provide
the source of the Runtime Library either.

## 3. Limits

This permission does not cover:

- the Runtime Library apart from a Built Work, in source or compiled form,
- a work whose main purpose is to provide the Runtime Library, or a replacement derived from it, to other programs,
- any other part of Bray, such as its compiler and tools.

The License applies to these without this permission.

When the Runtime Library in a Built Work is modified, the License still applies to that modified Runtime Library. You
must provide its source as sections 6 and 13 of the License require. This does not extend to Your Code.

## 4. Modified versions

When you convey a modified version of the Runtime Library, you may keep this permission for your version or remove it,
as section 7 of the License describes.
