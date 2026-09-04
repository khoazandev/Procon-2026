import torch
import torch.nn as nn
import torch.nn.functional as F

class SEBlock(nn.Module):
    """
    Squeeze-and-Excitation Channel Attention Block.
    Dynamically re-weights spatial feature maps (e.g. highlighting chokepoints and fuel crises).
    """
    def __init__(self, channels: int, reduction: int = 4):
        super().__init__()
        self.fc1 = nn.Linear(channels, max(4, channels // reduction))
        self.fc2 = nn.Linear(max(4, channels // reduction), channels)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        b, c, _, _ = x.size()
        # Squeeze
        y = F.adaptive_avg_pool2d(x, 1).view(b, c)
        # Excitation
        y = F.relu(self.fc1(y))
        y = torch.sigmoid(self.fc2(y)).view(b, c, 1, 1)
        return x * y

class HexResidualBlock(nn.Module):
    """
    Hexagon-aware Residual Block with Skip Connection and SE-Attention.
    """
    def __init__(self, channels: int):
        super().__init__()
        self.conv1 = nn.Conv2d(channels, channels, kernel_size=3, padding=1, bias=False)
        self.bn1 = nn.BatchNorm2d(channels)
        self.conv2 = nn.Conv2d(channels, channels, kernel_size=3, padding=1, bias=False)
        self.bn2 = nn.BatchNorm2d(channels)
        self.se = SEBlock(channels)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        residual = x
        out = F.relu(self.bn1(self.conv1(x)))
        out = self.bn2(self.conv2(out))
        out = self.se(out)
        out += residual
        return F.relu(out)

class HexudonDualHeadNet(nn.Module):
    """
    Grandmaster SE-ResNet Architecture with Squeeze-and-Excitation Attention for HEXUDON.
    Combines 64-channel deep receptive field with sub-3ms inference latency.
    """
    def __init__(self, in_channels: int = 12, num_actions: int = 7):
        super().__init__()

        # Input Stem
        self.stem_conv = nn.Conv2d(in_channels, 64, kernel_size=3, padding=1, bias=False)
        self.stem_bn = nn.BatchNorm2d(64)

        # Deep Residual Backbone with Attention
        self.res1 = HexResidualBlock(64)
        self.res2 = HexResidualBlock(64)
        self.res3 = HexResidualBlock(64)
        self.res4 = HexResidualBlock(64)

        # Global spatial aggregation (seamlessly handles any map size 8x8 to 32x32)
        self.pool = nn.AdaptiveAvgPool2d((4, 4))

        # Policy Head (Action probabilities)
        self.policy_fc1 = nn.Linear(64 * 4 * 4, 128)
        self.policy_bn = nn.BatchNorm1d(128)
        self.policy_fc2 = nn.Linear(128, num_actions)

        # Value Head (Expected game outcome in [-1, 1])
        self.value_fc1 = nn.Linear(64 * 4 * 4, 64)
        self.value_fc2 = nn.Linear(64, 1)

    def forward(self, x: torch.Tensor) -> tuple[torch.Tensor, torch.Tensor]:
        # Input stem
        x = F.relu(self.stem_bn(self.stem_conv(x)))

        # ResNet Backbone
        x = self.res1(x)
        x = self.res2(x)
        x = self.res3(x)
        x = self.res4(x)

        # Spatial Pooling
        x_pool = self.pool(x)
        x_flat = x_pool.view(x_pool.size(0), -1)

        # Policy Head
        if x_flat.size(0) > 1:
            p = F.relu(self.policy_bn(self.policy_fc1(x_flat)))
        else:
            p = F.relu(self.policy_fc1(x_flat))
        policy_logits = self.policy_fc2(p)

        # Value Head
        v = F.relu(self.value_fc1(x_flat))
        value = torch.tanh(self.value_fc2(v))

        return policy_logits, value
