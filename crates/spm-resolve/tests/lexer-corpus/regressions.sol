// SPDX-License-Identifier: MIT
pragma solidity ^0.8.0;

// Each case below once made spm's scanner disagree with solar.

// forge-std StdUtils.sol: a comment ending in "." right before an import.
import {IMulticall3} from "./interfaces/IMulticall3.sol";
// TODO Remove import.
import {VmSafe} from "./Vm.sol";

/**
 * A doc comment ending with a full stop.
 */
import {Address} from "../utils/Address.sol";

contract Regressions {}
